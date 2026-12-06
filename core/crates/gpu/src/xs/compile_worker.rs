//! Driver compiles in short-lived worker processes (`xsemu-core compile-worker`): the host's driver keeps what a compile
//! allocated for the life of its process, refused compiles above all, so a run that compiles in its own process grows
//! until the PC pages and every compile stalls. A run with workers on hands each pipeline its caches don't hold to a
//! worker, the same program under the same name, which compiles it on its own device, keeps its compiled form in the
//! sandbox's pipeline cache and answers; the run then has the driver read that form back (`CachedPSO`), in
//! milliseconds, since the driver's own cache, kept for each executable name, holds what the worker made. A worker that
//! has grown past its budget says so in its answers, takes no more jobs and exits once its last one is answered, a clean
//! exit, so the driver keeps what it made; the next job starts a new one.
//!
//! Jobs and answers are frames on the worker's stdin and stdout: a 4-byte little-endian length, then the frame. Plain
//! Rust but for the processes ([`compile`], [`serve`]).

use super::record::codec::{Reader, Writer};

/// A compile a worker does: a compute pipeline's DXIL and the key a refusal of it is kept under, or a graphics state as
/// the pipeline record writes it and its stages' DXIL by stage tag.
#[derive(Clone, Debug, PartialEq)]
pub enum Job {
    Compute { dxil: Vec<u8>, refusal: [u8; 16] },
    Graphics { g: Vec<u8>, stages: Vec<(u8, Vec<u8>)> },
}

/// A worker's answer to job `id`: `hr` 0 once the compiled form is kept, else the driver's or the worker's failure and
/// why; its private bytes after the job, and whether it takes no more jobs.
#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    pub id: u64,
    pub hr: i32,
    pub why: String,
    pub private: u64,
    pub draining: bool,
}

pub fn job_frame(id: u64, job: &Job) -> Vec<u8> {
    let mut w = Writer::default();
    w.u64(id);
    match job {
        Job::Compute { dxil, refusal } => {
            w.u8(0);
            w.0.extend_from_slice(refusal);
            w.bytes(dxil);
        }
        Job::Graphics { g, stages } => {
            w.u8(1);
            w.bytes(g);
            w.list(stages, |w, (tag, dxil)| {
                w.u8(*tag);
                w.bytes(dxil);
            });
        }
    }
    w.0
}

pub fn read_job(b: &[u8]) -> Option<(u64, Job)> {
    let mut r = Reader::new(b);
    let id = r.u64()?;
    let job = match r.u8()? {
        0 => Job::Compute { refusal: r.take(16)?.try_into().ok()?, dxil: r.bytes()?.to_vec() },
        1 => Job::Graphics { g: r.bytes()?.to_vec(), stages: r.list(5, |r| Some((r.u8()?, r.bytes()?.to_vec())))? },
        _ => return None,
    };
    r.done().then_some((id, job))
}

pub fn answer_frame(a: &Answer) -> Vec<u8> {
    let mut w = Writer::default();
    w.u64(a.id);
    w.u32(a.hr as u32);
    w.bytes(a.why.as_bytes());
    w.u64(a.private);
    w.bool(a.draining);
    w.0
}

pub fn read_answer(b: &[u8]) -> Option<Answer> {
    let mut r = Reader::new(b);
    let a = Answer {
        id: r.u64()?,
        hr: r.u32()? as i32,
        why: String::from_utf8(r.bytes()?.to_vec()).ok()?,
        private: r.u64()?,
        draining: r.bool()?,
    };
    r.done().then_some(a)
}

/// The longest frame either side takes: past any pipeline's DXIL.
const MAX_FRAME: usize = 256 << 20;

/// Writes `frame` with its length.
pub fn write_frame(w: &mut impl std::io::Write, frame: &[u8]) -> std::io::Result<()> {
    w.write_all(&(frame.len() as u32).to_le_bytes())?;
    w.write_all(frame)?;
    w.flush()
}

/// The next frame, `None` at the end of the stream; a torn or oversized one is an error.
pub fn read_frame(r: &mut impl std::io::Read) -> std::io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("a frame of {len} bytes")));
    }
    let mut frame = vec![0; len];
    r.read_exact(&mut frame)?;
    Ok(Some(frame))
}

/// Whether a worker of `private` bytes is past `budget_mb` and takes no more jobs; 0 never is.
pub fn past_budget(private: u64, budget_mb: u64) -> bool {
    budget_mb > 0 && private >= budget_mb << 20
}

#[cfg(windows)]
pub use host::{Client, compile, describe, enable, enabled, serve, workers_private};

#[cfg(windows)]
mod host {
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::io::{BufReader, BufWriter};
    use std::path::PathBuf;
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::sync::mpsc::{Sender, channel};
    use std::sync::{Arc, Mutex, OnceLock};

    use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG};
    use windows::Win32::Graphics::Direct3D12::ID3D12RootSignature;

    use xsemu_telemetry::Owner;
    use xsemu_telemetry::alloc::owner_scope;
    use xsemu_telemetry::thread::{Role, spawn, spawn_with_stack};

    use super::{Answer, Job, answer_frame, job_frame, past_budget, read_answer, read_frame, read_job, write_frame};
    use crate::device::Gpu;
    use crate::xs::compile;

    /// How the run starts its workers, and the ones it has.
    pub struct Client {
        exe: PathBuf,
        args: Vec<OsString>,
        workers: Mutex<Vec<Arc<Worker>>>,
        next: AtomicU64,
        /// Workers started, jobs done in them, and the most private bytes one has said it holds.
        pub started: AtomicU64,
        pub jobs: AtomicU64,
        pub highest: AtomicU64,
    }

    struct Worker {
        child: Mutex<Child>,
        stdin: Mutex<Option<BufWriter<ChildStdin>>>,
        waiting: Mutex<HashMap<u64, Sender<Answer>>>,
        in_flight: AtomicUsize,
        draining: AtomicBool,
        ended: AtomicBool,
        private: AtomicU64,
    }

    static CLIENT: OnceLock<Client> = OnceLock::new();

    /// Hands this process's driver compiles to workers from now on: `exe compile-worker` with `args`.
    pub fn enable(exe: PathBuf, args: Vec<OsString>) {
        let _ = CLIENT.set(Client {
            exe,
            args,
            workers: Mutex::new(Vec::new()),
            next: AtomicU64::new(1),
            started: AtomicU64::new(0),
            jobs: AtomicU64::new(0),
            highest: AtomicU64::new(0),
        });
    }

    /// The workers' client, once [`enable`]d.
    pub fn enabled() -> Option<&'static Client> {
        CLIENT.get()
    }

    /// The private bytes of the workers running, as they last said.
    pub fn workers_private() -> u64 {
        CLIENT
            .get()
            .map_or(0, |c| c.workers.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|w| w.private.load(Ordering::Relaxed)).sum())
    }

    /// The stop notes' line: `None` with workers off.
    pub fn describe() -> Option<String> {
        let c = CLIENT.get()?;
        let mb = |b: u64| b >> 20;
        Some(format!(
            "{} started, {} jobs; {} MB private now, at most {} MB in one",
            c.started.load(Ordering::Relaxed),
            c.jobs.load(Ordering::Relaxed),
            mb(workers_private()),
            mb(c.highest.load(Ordering::Relaxed))
        ))
    }

    /// Tells the ledger the workers' private bytes (`gpu.compile_workers`).
    fn tell_ledger() {
        xsemu_telemetry::gpu::set_compile_workers(workers_private());
    }

    /// `job` compiled in a worker: `None` with workers off, or when none takes it (the caller compiles itself); else the
    /// worker's answer, `Ok` once the compiled form is kept in the pipeline cache. A job a worker doesn't take, or that
    /// a worker ends without answering, goes to another worker once.
    pub fn compile(job: impl FnOnce() -> Job) -> Option<Result<(), i32>> {
        let client = CLIENT.get()?;
        let mut job = Some(job);
        let mut frame = Vec::new();
        for attempt in 0..2 {
            let worker = client.worker()?;
            if let Some(job) = job.take() {
                frame = job_frame(0, &job());
            }
            let id = client.next.fetch_add(1, Ordering::Relaxed);
            frame[..8].copy_from_slice(&id.to_le_bytes());
            let bytes = &frame;
            let (tx, rx) = channel();
            let waiting = {
                let mut waiting = worker.waiting.lock().unwrap_or_else(|e| e.into_inner());
                !worker.ended.load(Ordering::Relaxed) && waiting.insert(id, tx).is_none()
            };
            let sent =
                waiting && worker.stdin.lock().unwrap_or_else(|e| e.into_inner()).as_mut().is_some_and(|s| write_frame(s, bytes).is_ok());
            if !sent {
                worker.waiting.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                worker.ended.store(true, Ordering::Relaxed);
                client.release(&worker, false);
                continue;
            }
            let Ok(a) = rx.recv() else {
                client.release(&worker, false);
                if attempt == 0 {
                    continue;
                }
                return Some(Err(E_FAIL.0));
            };
            client.jobs.fetch_add(1, Ordering::Relaxed);
            worker.private.store(a.private, Ordering::Relaxed);
            client.highest.fetch_max(a.private, Ordering::Relaxed);
            tell_ledger();
            if a.hr != 0 && !a.why.is_empty() {
                eprintln!("xsemu-core: compile worker: {}", a.why);
            }
            client.release(&worker, a.draining);
            return Some(if a.hr == 0 { Ok(()) } else { Err(a.hr) });
        }
        None
    }

    impl Client {
        /// A worker taking jobs, one in flight more: the newest that isn't draining or ended, else a new one.
        fn worker(&self) -> Option<Arc<Worker>> {
            let mut workers = self.workers.lock().unwrap_or_else(|e| e.into_inner());
            workers.retain(|w| !(w.ended.load(Ordering::Relaxed) && w.in_flight.load(Ordering::Relaxed) == 0));
            if let Some(w) = workers.iter().rev().find(|w| !w.draining.load(Ordering::Relaxed) && !w.ended.load(Ordering::Relaxed)) {
                w.in_flight.fetch_add(1, Ordering::Relaxed);
                return Some(w.clone());
            }
            let w = self.start().inspect_err(|e| eprintln!("xsemu-core: compile worker: can't start one: {e}")).ok()?;
            w.in_flight.fetch_add(1, Ordering::Relaxed);
            workers.push(w.clone());
            Some(w)
        }

        /// One job fewer in flight on `worker`, draining from now on if it said so; a draining or ended worker with none
        /// left has its input closed, which ends it. Under the workers' lock, so no job is handed a worker as it closes.
        fn release(&self, worker: &Worker, draining: bool) {
            let _workers = self.workers.lock().unwrap_or_else(|e| e.into_inner());
            if draining {
                worker.draining.store(true, Ordering::Relaxed);
            }
            let left = worker.in_flight.fetch_sub(1, Ordering::Relaxed) - 1;
            if left == 0 && (worker.draining.load(Ordering::Relaxed) || worker.ended.load(Ordering::Relaxed)) {
                worker.stdin.lock().unwrap_or_else(|e| e.into_inner()).take();
            }
        }

        fn start(&self) -> std::io::Result<Arc<Worker>> {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
            let mut child = Command::new(&self.exe)
                .arg("compile-worker")
                .args(&self.args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS)
                .spawn()?;
            let stdin = child.stdin.take().map(BufWriter::new);
            let stdout = child.stdout.take().ok_or_else(|| std::io::Error::other("no stdout"))?;
            let worker = Arc::new(Worker {
                child: Mutex::new(child),
                stdin: Mutex::new(stdin),
                waiting: Mutex::new(HashMap::new()),
                in_flight: AtomicUsize::new(0),
                draining: AtomicBool::new(false),
                ended: AtomicBool::new(false),
                private: AtomicU64::new(0),
            });
            let n = self.started.fetch_add(1, Ordering::Relaxed);
            let reading = worker.clone();
            spawn(&format!("compile-worker-{n}"), Role::ShaderCompile, move || reading.read(n, stdout))?;
            Ok(worker)
        }
    }

    impl Worker {
        /// Hands each answer to the job waiting on it until the worker's output ends, then ends the jobs left and logs
        /// how worker `n` exited.
        fn read(&self, n: u64, stdout: std::process::ChildStdout) {
            let _scope = owner_scope(Owner::GpuObjects);
            let mut r = BufReader::new(stdout);
            let mut answers = 0u64;
            while let Ok(Some(frame)) = read_frame(&mut r) {
                let Some(a) = read_answer(&frame) else { break };
                answers += 1;
                if let Some(tx) = self.waiting.lock().unwrap_or_else(|e| e.into_inner()).remove(&a.id) {
                    let _ = tx.send(a);
                }
            }
            self.ended.store(true, Ordering::Relaxed);
            self.waiting.lock().unwrap_or_else(|e| e.into_inner()).clear();
            let exit = self.child.lock().unwrap_or_else(|e| e.into_inner()).wait();
            let last = self.private.swap(0, Ordering::Relaxed) >> 20;
            let exit = exit.map_or_else(|e| e.to_string(), |s| s.to_string());
            eprintln!("xsemu-core: compile worker {n}: {exit} after {answers} jobs, {last} MB private at its last");
            tell_ledger();
        }
    }

    /// The private bytes this process holds.
    fn private_bytes() -> u64 {
        use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
        use windows::Win32::System::Threading::GetCurrentProcess;
        let mut c = PROCESS_MEMORY_COUNTERS_EX { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
        // SAFETY: `c` is sized as its `cb` says.
        let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut c).cast::<PROCESS_MEMORY_COUNTERS>(), c.cb) };
        if ok.is_ok() { c.PrivateUsage as u64 } else { 0 }
    }

    /// The worker: compiles each job on `gpu` on a thread of its own as it comes, answers it, and once its private
    /// bytes pass `budget_mb` says so in every answer after. It returns when its input ends and its last job is
    /// answered: a clean exit, so the driver keeps what it made.
    pub fn serve(gpu: Arc<Gpu>, budget_mb: u64) -> i32 {
        let _scope = owner_scope(Owner::GpuObjects);
        let roots = match crate::xs::pipeline::roots_on(&gpu.device) {
            Ok(r) => Arc::new(r),
            Err(e) => {
                eprintln!("xsemu-core: compile worker: the root signatures: {e}");
                return 1;
            }
        };
        let out = Arc::new(Mutex::new(BufWriter::new(std::io::stdout())));
        let draining = Arc::new(AtomicBool::new(false));
        let mut input = BufReader::new(std::io::stdin());
        let mut jobs = Vec::new();
        loop {
            let frame = match read_frame(&mut input) {
                Ok(Some(f)) => f,
                Ok(None) => break,
                Err(e) => {
                    eprintln!("xsemu-core: compile worker: its input: {e}");
                    break;
                }
            };
            let id = u64::from_le_bytes(frame.get(..8).and_then(|b| b.try_into().ok()).unwrap_or_default());
            let answer = {
                let (out, draining) = (out.clone(), draining.clone());
                move |outcome: Result<(), (i32, String)>| {
                    let private = private_bytes();
                    if past_budget(private, budget_mb) {
                        draining.store(true, Ordering::Relaxed);
                    }
                    let (hr, why) = outcome.err().unwrap_or((0, String::new()));
                    let a = Answer { id, hr, why, private, draining: draining.load(Ordering::Relaxed) };
                    let _ = write_frame(&mut *out.lock().unwrap_or_else(|e| e.into_inner()), &answer_frame(&a));
                }
            };
            let (gpu, roots, answered) = (gpu.clone(), roots.clone(), answer.clone());
            let job = spawn_with_stack("compile-worker-job", Role::ShaderCompile, Some(compile::stack_bytes()), move || {
                let _scope = owner_scope(Owner::GpuObjects);
                answered(match read_job(&frame) {
                    Some((_, job)) => build(&gpu, &roots, &job),
                    None => Err((E_INVALIDARG.0, "a job that doesn't read".to_string())),
                });
            });
            match job {
                Ok(j) => jobs.push(j),
                Err(e) => answer(Err((E_FAIL.0, format!("a job's thread: {e}")))),
            }
            jobs.retain(|j| !j.is_finished());
        }
        for j in jobs {
            let _ = j.join();
        }
        0
    }

    fn build(gpu: &Gpu, roots: &(ID3D12RootSignature, ID3D12RootSignature), job: &Job) -> Result<(), (i32, String)> {
        crate::xs::pipeline::compile_job(&gpu.device, roots, job)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jobs_and_answers_read_back_as_written() {
        let jobs = [
            Job::Compute { dxil: vec![1, 2, 3], refusal: [7; 16] },
            Job::Graphics { g: vec![9; 40], stages: vec![(0, vec![4; 10]), (1, vec![5; 3])] },
        ];
        for (id, job) in jobs.iter().enumerate() {
            assert_eq!(read_job(&job_frame(id as u64, job)), Some((id as u64, job.clone())));
        }
        let a = Answer { id: 3, hr: 0x8007_000Eu32 as i32, why: "refused".into(), private: 5 << 30, draining: true };
        assert_eq!(read_answer(&answer_frame(&a)), Some(a.clone()));
        let mut torn = job_frame(1, &jobs[1]);
        torn.pop();
        assert_eq!(read_job(&torn), None);
        torn = answer_frame(&a);
        torn.push(0);
        assert_eq!(read_answer(&torn), None, "a byte past the answer");
    }

    #[test]
    fn frames_read_back_until_the_stream_ends() {
        let mut stream = Vec::new();
        write_frame(&mut stream, b"one").unwrap();
        write_frame(&mut stream, b"").unwrap();
        let mut r = std::io::Cursor::new(stream.clone());
        assert_eq!(read_frame(&mut r).unwrap().as_deref(), Some(&b"one"[..]));
        assert_eq!(read_frame(&mut r).unwrap().as_deref(), Some(&b""[..]));
        assert_eq!(read_frame(&mut r).unwrap(), None);
        stream.truncate(5);
        let mut r = std::io::Cursor::new(stream);
        assert!(read_frame(&mut r).is_err(), "a torn frame");
        let mut r = std::io::Cursor::new(u32::MAX.to_le_bytes().to_vec());
        assert!(read_frame(&mut r).is_err(), "past the longest frame");
    }

    #[test]
    fn a_worker_past_its_budget_takes_no_more_jobs() {
        assert!(!past_budget((3 << 30) - 1, 3072));
        assert!(past_budget(3 << 30, 3072));
        assert!(!past_budget(u64::MAX, 0), "0 is no budget");
    }
}
