#include "theme/Theme.h"

#include <QApplication>
#include <QLabel>
#include <QPushButton>
#include <QScrollArea>
#include <QScrollBar>
#include <QStyleOptionSlider>
#include <QTest>
#include <QVBoxLayout>

// Scroll bars from the theme's style sheet, on a scroll area the way the pages build theirs: a tall
// column of rows with a button in it.
class TstScrolling : public QObject {
    Q_OBJECT

private:
    struct Page {
        QScrollArea* area = nullptr;
        QPushButton* button = nullptr;
        QLabel* text = nullptr;
        QPushButton* wall = nullptr; // a button under most of the content, where swipes and taps land
        int clicks = 0;
        int wallClicks = 0;
    };

    static QScrollBar* bar(const Page& p) { return p.area->verticalScrollBar(); }

    // a 400 px tall view onto 3000 px of rows: a button 100 px down, inside the first view, some text,
    // then the wall from 280 px down
    void build(Page& p)
    {
        p.area = new QScrollArea;
        p.area->setAttribute(Qt::WA_DeleteOnClose);
        p.area->setWidgetResizable(true);
        p.area->setFrameShape(QFrame::NoFrame);
        auto* inner = new QWidget;
        auto* v = new QVBoxLayout(inner);
        v->setContentsMargins(20, 100, 20, 0);
        p.button = new QPushButton(QStringLiteral("Install"));
        p.button->setFixedSize(200, 60);
        v->addWidget(p.button);
        v->addSpacing(40);
        p.text = new QLabel(QStringLiteral("Selectable text that a mouse drag selects, line after line of it"));
        p.text->setTextInteractionFlags(Qt::TextSelectableByMouse);
        p.text->setWordWrap(true);
        p.text->setFixedSize(300, 60);
        v->addWidget(p.text);
        p.wall = new QPushButton(QStringLiteral("Wall"));
        p.wall->setFixedHeight(2400);
        v->addWidget(p.wall);
        v->addSpacing(400);
        p.area->setWidget(inner);
        p.area->resize(500, 400);
        p.area->show();
        QVERIFY(QTest::qWaitForWindowExposed(p.area));
        connect(p.button, &QPushButton::clicked, p.area, [&p] { ++p.clicks; });
        connect(p.wall, &QPushButton::clicked, p.area, [&p] { ++p.wallClicks; });
        QCOMPARE(bar(p)->value(), 0);
    }

private slots:
    void initTestCase()
    {
        Theme::instance().install(*qApp);
    }

    void cleanup()
    {
        for (QWidget* w : QApplication::topLevelWidgets())
            w->close();
        QTest::qWait(10);
    }

    // The bars are wide enough for a finger in both palettes, the handle takes a press across the bar's
    // whole width, and on a very long page it stays long enough to find.
    void barIsWideWithALongHandle_data()
    {
        QTest::addColumn<int>("mode");
        QTest::newRow("light") << int(Theme::Mode::Light);
        QTest::newRow("dark") << int(Theme::Mode::Dark);
    }
    void barIsWideWithALongHandle()
    {
        QFETCH(int, mode);
        Theme::instance().setMode(Theme::Mode(mode));
        Page p;
        build(p);
        QScrollBar* b = bar(p);
        QVERIFY(b->isVisible());
        QCOMPARE(b->width(), Metrics::ScrollBar);
        QVERIFY(b->style()->pixelMetric(QStyle::PM_ScrollBarExtent, nullptr, b) >= Metrics::ScrollBar);

        p.area->widget()->setMinimumHeight(400 * 200);
        QTRY_VERIFY(b->maximum() > 400 * 150);
        QStyleOptionSlider opt;
        opt.initFrom(b);
        opt.orientation = Qt::Vertical;
        opt.minimum = b->minimum();
        opt.maximum = b->maximum();
        opt.sliderPosition = b->value();
        opt.sliderValue = b->value();
        opt.singleStep = b->singleStep();
        opt.pageStep = b->pageStep();
        opt.subControls = QStyle::SC_All;
        const QRect handle = b->style()->subControlRect(QStyle::CC_ScrollBar, &opt, QStyle::SC_ScrollBarSlider, b);
        // the handle's length is its shortest, plus the inset it is drawn with
        QVERIFY2(handle.height() >= Metrics::ScrollBarHandleMin && handle.height() <= Metrics::ScrollBarHandleMin + Metrics::ScrollBar / 2,
                 qPrintable(QString::number(handle.height())));
        QCOMPARE(handle.width(), Metrics::ScrollBar);
        // a press on the handle's outer edge, outside where it is drawn, still takes the handle
        QCOMPARE(b->style()->hitTestComplexControl(QStyle::CC_ScrollBar, &opt, QPoint(1, handle.center().y()), b),
                 QStyle::SC_ScrollBarSlider);
        Theme::instance().setMode(Theme::Mode::Dark);
    }

};

QTEST_MAIN(TstScrolling)
#include "tst_scrolling.moc"
