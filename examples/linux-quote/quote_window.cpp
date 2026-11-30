#include "libturbo.h"

#include <QApplication>
#include <QFile>
#include <QFormLayout>
#include <QLabel>
#include <QLineEdit>
#include <QPushButton>
#include <QSpinBox>
#include <QTest>
#include <QWidget>

#include <array>
#include <cstdio>
#include <cstring>
#include <memory>

namespace {
int64_t activeQuantity = 0;
int quantityCallbacks = 0;
int prefixCallbacks = 0;
int wrongPrefixCalls = 0;
}

extern "C" int64_t host_quantity()
{
    ++quantityCallbacks;
    return activeQuantity;
}

extern "C" const char *host_prefix(const char *label)
{
    ++prefixCallbacks;
    if (std::strcmp(label, "quote_total") == 0)
        return "Total: €";
    ++wrongPrefixCalls;
    return "Unexpected label: ";
}

int main(int argc, char **argv)
{
    QApplication app(argc, argv);
    const QStringList args = app.arguments();
    const bool testing = args.size() == 4 && args[1] == "--test";
    if (!testing && args.size() != 2)
        qFatal("Usage: quote-window quote.tb | --test quote.tb screenshot.png");

    QFile source(args[testing ? 2 : 1]);
    if (!source.open(QIODevice::ReadOnly))
        qFatal("Unable to open quote source: %s", qPrintable(source.errorString()));
    const QByteArray code = source.readAll();

    std::unique_ptr<TurboVm, decltype(&turbo_vm_free)> vm(turbo_vm_new(), turbo_vm_free);
    if (!vm)
        qFatal("Unable to create Turbo VM");
    if (!turbo_vm_register_host_fn(vm.get(), "host_quantity",
                                   reinterpret_cast<const void *>(host_quantity))
        || !turbo_vm_register_host_fn(vm.get(), "host_prefix",
                                      reinterpret_cast<const void *>(host_prefix))
        || !turbo_eval(vm.get(), code.constData())) {
        qFatal("Unable to load quote rules: %s", turbo_vm_last_error(vm.get()));
    }

    QWidget window;
    window.setWindowTitle("Order quote");
    window.setMinimumWidth(320);
    QFormLayout layout(&window);
    QSpinBox quantity;
    quantity.setRange(1, 99);
    QPushButton calculate("Calculate");
    QLabel total("Enter a quantity and calculate.");
    layout.addRow("Quantity", &quantity);
    layout.addRow(&calculate);
    layout.addRow(&total);
    QWidget::setTabOrder(&quantity, &calculate);

    int completedQuotes = 0;
    int64_t lastCents = -1;
    QObject::connect(&calculate, &QPushButton::clicked, &window, [&] {
        activeQuantity = quantity.value();
        if (!turbo_call_i64(vm.get(), "quote_total", &lastCents))
            qFatal("Unable to calculate quote: %s", turbo_vm_last_error(vm.get()));
        const char *caption = turbo_call_str(vm.get(), "quote_caption");
        if (!caption)
            qFatal("Unable to format quote: %s", turbo_vm_last_error(vm.get()));
        total.setText(QString::fromUtf8(caption));
        ++completedQuotes;
    });

    window.show();
    if (!testing)
        return app.exec();
    QApplication::processEvents();
    if (!window.isVisible() || app.platformName() != "offscreen")
        qFatal("Expected visible Qt widgets on the offscreen platform");

    struct Case { int quantity; int64_t cents; const char *caption; bool keyboard; };
    const std::array<Case, 6> cases = {{
        {1, 750, "Total: €7.50", false},
        {9, 6750, "Total: €67.50", true},
        {10, 6750, "Total: €67.50", false},
        {11, 7425, "Total: €74.25", true},
        {99, 66825, "Total: €668.25", false},
        {1, 750, "Total: €7.50", true},
    }};
    QLineEdit *quantityEditor = quantity.findChild<QLineEdit *>();
    if (!quantityEditor)
        qFatal("Unable to find quantity editor");
    for (const auto &test : cases) {
        if (test.keyboard) {
            quantity.setFocus();
            quantityEditor->selectAll();
            QTest::keyClicks(quantityEditor, QString::number(test.quantity));
            QTest::keyClick(quantityEditor, Qt::Key_Tab);
            if (!calculate.hasFocus())
                qFatal("Tab did not focus the calculate button");
            QTest::keyClick(&calculate, Qt::Key_Space);
        } else {
            quantity.setValue(test.quantity);
            QTest::mouseClick(&calculate, Qt::LeftButton);
        }
        if (quantity.value() != test.quantity || lastCents != test.cents
            || total.text() != QString::fromUtf8(test.caption)) {
            qFatal("Boundary quote failed for %d: quantity=%d cents=%lld caption=%s",
                   test.quantity, quantity.value(), static_cast<long long>(lastCents),
                   qPrintable(total.text()));
        }
    }

    for (int repetition = 0; repetition < 10; ++repetition) {
        for (int units = 1; units <= 99; ++units) {
            quantity.setValue(units);
            calculate.click();
            const int64_t expected = units * (units < 10 ? 750 : 675);
            const QString expectedCaption =
                QString("Total: €%1.%2").arg(expected / 100).arg(expected % 100, 2, 10, QChar('0'));
            if (lastCents != expected || total.text() != expectedCaption)
                qFatal("Repeated quote failed at repetition %d, quantity %d", repetition, units);
        }
    }

    if (completedQuotes != 996 || quantityCallbacks != 1992 || prefixCallbacks != 996
        || wrongPrefixCalls != 0)
        qFatal("Unexpected signal or host callback count");
    QApplication::processEvents();
    const QPixmap screenshot = window.grab();
    if (screenshot.isNull() || !screenshot.save(args[3], "PNG"))
        qFatal("Unable to capture the offscreen window");

    std::printf("Qt platform=%s, mouse=3, keyboard=3, repeated=990, completed=%d\n",
                qPrintable(app.platformName()), completedQuotes);
    std::printf("Turbo integer results=%d, Turbo UTF-8 results=%d, "
                "quantity callbacks=%d, string callbacks=%d\n",
                completedQuotes, completedQuotes, quantityCallbacks, prefixCallbacks);
    std::printf("Final quote: %s, screenshot=%dx%d\n",
                qPrintable(total.text()), screenshot.width(), screenshot.height());
    window.close();
}
