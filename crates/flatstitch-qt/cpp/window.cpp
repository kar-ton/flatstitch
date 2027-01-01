// The Qt 6 Widgets window. Layout mirrors flatstitch_qt.py (v1.1.0);
// every decision is delegated to the Rust Backend (src/qt.rs).

#include "flatstitch-qt/cpp/window.h"
#include "flatstitch-qt/src/qt.rs.h"

#include <QApplication>
#include <QCheckBox>
#include <QCloseEvent>
#include <QComboBox>
#include <QDesktopServices>
#include <QDialog>
#include <QDialogButtonBox>
#include <QDoubleSpinBox>
#include <QDragEnterEvent>
#include <QDropEvent>
#include <QFileDialog>
#include <QFileInfo>
#include <QFontDatabase>
#include <QGridLayout>
#include <QGroupBox>
#include <QHash>
#include <QHBoxLayout>
#include <QImage>
#include <QLabel>
#include <QLineEdit>
#include <QListWidget>
#include <QMainWindow>
#include <QMessageBox>
#include <QMimeData>
#include <QPixmap>
#include <QPlainTextEdit>
#include <QPointer>
#include <QProgressBar>
#include <QPushButton>
#include <QScrollArea>
#include <QScrollBar>
#include <QSpinBox>
#include <QTabWidget>
#include <QToolButton>
#include <QUrl>
#include <QVBoxLayout>

#include <atomic>

namespace fsqt {
namespace {

QString qs(const rust::String& s) { return QString::fromUtf8(s.data(), int(s.size())); }
rust::String rs(const QString& s) {
  QByteArray b = s.toUtf8();
  return rust::String(b.constData(), size_t(b.size()));
}
QString T(const char* key) { return qs(tr(key)); }

QPixmap pixmap(const Msg& m) {
  // QImage does not own the data: copy before the Msg goes away.
  QImage img(m.rgb.data(), int(m.width), int(m.height), int(m.width) * 3,
             QImage::Format_RGB888);
  return QPixmap::fromImage(img.copy());
}

class Window;
QPointer<Window> g_window;
std::atomic<bool> g_wake_pending{false};

class Window : public QMainWindow {
 public:
  Window(rust::Box<Backend> b) : backend(std::move(b)) {
    setAcceptDrops(true);
    resize(1080, 820);
    build();
  }

  void checkUpdatesOnStart() { backend->check_updates_on_start(); }

  void addPaths(const QStringList& paths) {
    rust::Vec<rust::String> v;
    for (const QString& p : paths) v.push_back(rs(p));
    backend->add_paths(std::move(v));
    syncRows();
    poll();
  }

  void poll() {
    g_wake_pending = false;
    bool rows = false;
    for (const Msg& m : backend->poll()) {
      switch (m.kind) {
        case 1: {  // thumbnail
          QString p = qs(m.path);
          thumbs[p] = pixmap(m);
          if (auto* l = thumbLabels.value(p)) l->setPixmap(thumbs[p]);
          break;
        }
        case 2:
          thumbs.remove(qs(m.path));
          rows = true;
          break;
        case 3:
          resultOk = m.flag;
          resultPix = m.flag ? pixmap(m) : QPixmap();
          haveResult = true;
          break;
        case 4:
          logView->appendPlainText(qs(m.text));
          break;
        case 7:
          if (m.flag) tabs->setCurrentIndex(1);
          break;
        case 8:
          dialogs.push_back({qs(m.text), qs(m.body), m.flag, m.info});
          break;
        case 9:
          closing = true;
          break;
        default:  // 5 progress, 6 output: read below
          break;
      }
    }
    if (rows) syncRows();
    syncControls();
    syncResult();
    // Modal boxes run a nested loop: take them off the queue first.
    while (!dialogs.isEmpty()) {
      Pending d = dialogs.takeFirst();
      if (d.error)
        QMessageBox::critical(this, d.title, d.body);
      else if (d.info)
        QMessageBox::information(this, d.title, d.body);
      else
        QMessageBox::warning(this, d.title, d.body);
    }
    if (closing) close();
  }

 protected:
  void dragEnterEvent(QDragEnterEvent* e) override {
    if (e->mimeData()->hasUrls() && !backend->running()) e->acceptProposedAction();
  }
  void dropEvent(QDropEvent* e) override {
    QStringList paths;
    for (const QUrl& u : e->mimeData()->urls())
      if (u.isLocalFile()) paths << u.toLocalFile();
    addPaths(paths);
  }
  void closeEvent(QCloseEvent* e) override {
    backend->shutdown();
    e->accept();
  }

 private:
  struct Pending {
    QString title, body;
    bool error, info;
  };

  rust::Box<Backend> backend;
  QHash<QString, QPixmap> thumbs;
  QHash<QString, QLabel*> thumbLabels;
  QHash<QString, QListWidgetItem*> rowItems;
  QList<Pending> dialogs;
  QPixmap resultPix;
  bool haveResult = false, resultOk = false;
  bool building = false, closing = false;

  QList<QWidget*> lockWhileRunning;
  QWidget* updateBar = nullptr;
  QString updateShown;
  QLabel* countLabel = nullptr;
  QListWidget* listw = nullptr;
  QLabel* dropHint = nullptr;
  QComboBox *detector = nullptr, *background = nullptr, *compression = nullptr,
            *interp = nullptr;
  QCheckBox *bundle = nullptr, *orient = nullptr, *downscaleAuto = nullptr;
  QDoubleSpinBox *downscale = nullptr, *sharpen = nullptr;
  QSpinBox *inliers = nullptr, *jobs = nullptr;
  QToolButton* advToggle = nullptr;
  QWidget* advPanel = nullptr;
  QLineEdit* output = nullptr;
  QPushButton* stitchBtn = nullptr;
  QProgressBar* progress = nullptr;
  QLabel* status = nullptr;
  QTabWidget* tabs = nullptr;
  QPlainTextEdit* logView = nullptr;
  QLabel *resultPaths = nullptr, *resultPlaceholder = nullptr, *resultImage = nullptr;
  QPushButton* openBtn = nullptr;

  QComboBox* combo(uint8_t which, int selected) {
    auto* c = new QComboBox;
    for (const rust::String& s : option_labels(which)) c->addItem(qs(s));
    c->setCurrentIndex(selected);
    QObject::connect(c, &QComboBox::currentIndexChanged, this, [this] { pushSettings(); });
    return c;
  }

  void pushSettings() {
    if (building) return;
    UiSettings s;
    s.detector = detector->currentIndex();
    s.background = background->currentIndex();
    s.bundle = bundle->isChecked();
    s.orient = orient->isChecked();
    s.downscale_auto = downscaleAuto->isChecked();
    s.downscale = downscale->value();
    s.min_inliers = inliers->value();
    s.sharpen = sharpen->value();
    s.compression = compression->currentIndex();
    s.interpolation = interp->currentIndex();
    s.jobs = jobs->value();
    backend->set_settings(s);
  }

  void showHelp() {
    QDialog d(this);
    d.setWindowTitle(qs(help_title()));
    d.resize(680, 560);
    auto* lay = new QVBoxLayout(&d);
    auto* body = new QLabel(T("gui.help.body"));
    body->setTextFormat(Qt::PlainText);
    body->setWordWrap(true);
    body->setMargin(6);
    body->setAlignment(Qt::AlignLeft | Qt::AlignTop);
    body->setTextInteractionFlags(Qt::TextSelectableByMouse);
    auto* scroll = new QScrollArea;
    scroll->setWidgetResizable(true);
    scroll->setWidget(body);
    lay->addWidget(scroll, 1);
    auto* updates = new QHBoxLayout;
    auto* check = new QPushButton(T("gui.update.check_button"));
    // The answer appears in the window behind: close this one.
    QObject::connect(check, &QPushButton::clicked, &d, [this, &d] {
      d.accept();
      backend->check_updates();
    });
    updates->addWidget(check);
    auto* autoCheck = new QCheckBox(T("gui.update.auto_checkbox"));
    autoCheck->setChecked(backend->automatic_updates());
    QObject::connect(autoCheck, &QCheckBox::toggled, &d,
                     [this](bool on) { backend->set_automatic_updates(on); });
    updates->addWidget(autoCheck);
    updates->addStretch(1);
    lay->addLayout(updates);
    auto* buttons = new QDialogButtonBox(QDialogButtonBox::Ok);
    for (const auto& [key, url] : {std::pair{"gui.help.github", qs(github_url())},
                                   std::pair{"gui.help.report_bug", qs(issues_url())}}) {
      auto* b = buttons->addButton(T(key), QDialogButtonBox::ActionRole);
      b->setToolTip(url);
      QObject::connect(b, &QPushButton::clicked, &d, [u = url] { QDesktopServices::openUrl(QUrl(u)); });
    }
    QObject::connect(buttons, &QDialogButtonBox::accepted, &d, &QDialog::accept);
    lay->addWidget(buttons);
    d.exec();
  }

  // Builds (or, after a language switch, rebuilds) the whole window.
  void build() {
    building = true;
    const int prevTab = tabs ? tabs->currentIndex() : 0;
    const bool advOpen = advToggle && advToggle->isChecked();
    lockWhileRunning.clear();
    thumbLabels.clear();
    rowItems.clear();
    setWindowTitle(T("gui.window_title"));

    auto* central = new QWidget;
    auto* root = new QVBoxLayout(central);

    updateBar = new QWidget;
    new QHBoxLayout(updateBar);
    updateBar->setVisible(false);
    updateShown.clear();
    root->addWidget(updateBar);

    auto* bar = new QHBoxLayout;
    auto button = [&](const char* key, auto slot) {
      auto* b = new QPushButton(T(key));
      QObject::connect(b, &QPushButton::clicked, this, slot);
      bar->addWidget(b);
      lockWhileRunning << b;
    };
    button("gui.toolbar.add_files", [this] {
      QString filter = T("gui.dialog.filetype_images") + " (" + qs(image_patterns()) + ");;" +
                       T("gui.dialog.filetype_all") + " (*)";
      addPaths(QFileDialog::getOpenFileNames(this, T("gui.dialog.add_files_title"), QString(),
                                             filter));
    });
    button("gui.toolbar.add_folder", [this] {
      QString d = QFileDialog::getExistingDirectory(this, T("gui.dialog.add_folder_title"));
      if (!d.isEmpty()) addPaths({d});
    });
    button("gui.toolbar.clear_list", [this] {
      backend->clear();
      thumbs.clear();
      syncRows();
    });
    bar->addStretch(1);
    countLabel = new QLabel;
    bar->addWidget(countLabel);
    auto* helpBtn = new QPushButton(T("gui.help.button"));
    QObject::connect(helpBtn, &QPushButton::clicked, this, [this] { showHelp(); });
    bar->addWidget(helpBtn);
    root->addLayout(bar);

    auto* langRow = new QHBoxLayout;
    langRow->addStretch(1);
    langRow->addWidget(new QLabel(T("gui.settings.language_label")));
    auto* lang = new QComboBox;
    const QString current = qs(current_language());
    for (const Lang& l : languages()) {
      lang->addItem(qs(l.name), qs(l.code));
      if (qs(l.code) == current) lang->setCurrentIndex(lang->count() - 1);
    }
    QObject::connect(lang, &QComboBox::currentIndexChanged, this, [this, lang](int i) {
      QString code = lang->itemData(i).toString();
      if (code == qs(current_language())) return;
      backend->switch_language(rs(code));
      // Rebuild once this combo's signal has returned.
      QMetaObject::invokeMethod(this, [this] { build(); }, Qt::QueuedConnection);
    });
    langRow->addWidget(lang);
    lockWhileRunning << lang;
    root->addLayout(langRow);

    auto* group = new QGroupBox(T("gui.body.scans_label"));
    auto* gl = new QVBoxLayout(group);
    listw = new QListWidget;
    listw->setMinimumHeight(150);
    listw->setSelectionMode(QAbstractItemView::NoSelection);
    gl->addWidget(listw);
    dropHint = new QLabel(T("gui.body.drop_hint_with_dnd"));
    dropHint->setAlignment(Qt::AlignCenter);
    gl->addWidget(dropHint);
    root->addWidget(group, 1);

    const UiSettings st = backend->settings();
    auto* settingsBox = new QWidget;
    auto* sl = new QVBoxLayout(settingsBox);
    sl->setContentsMargins(0, 0, 0, 0);
    auto* row1 = new QHBoxLayout;
    row1->addWidget(new QLabel(T("gui.settings.detector_label")));
    detector = combo(0, st.detector);
    row1->addWidget(detector);
    row1->addWidget(new QLabel(T("gui.settings.background_label")));
    background = combo(1, st.background);
    row1->addWidget(background);
    row1->addStretch(1);
    sl->addLayout(row1);

    auto* row2 = new QHBoxLayout;
    bundle = new QCheckBox(T("gui.settings.bundle_checkbox"));
    bundle->setChecked(st.bundle);
    orient = new QCheckBox(T("gui.settings.auto_orient_checkbox"));
    orient->setChecked(st.orient);
    for (QCheckBox* c : {bundle, orient}) {
      QObject::connect(c, &QCheckBox::toggled, this, [this] { pushSettings(); });
      row2->addWidget(c);
    }
    row2->addStretch(1);
    advToggle = new QToolButton;
    advToggle->setText(T("gui.settings.advanced_toggle"));
    advToggle->setCheckable(true);
    advToggle->setToolButtonStyle(Qt::ToolButtonTextBesideIcon);
    row2->addWidget(advToggle);
    sl->addLayout(row2);

    advPanel = new QWidget;
    auto* al = new QGridLayout(advPanel);
    al->setContentsMargins(0, 0, 0, 0);
    auto dspin = [this](double lo, double hi, double step, double v) {
      auto* w = new QDoubleSpinBox;
      w->setDecimals(1);
      w->setRange(lo, hi);
      w->setSingleStep(step);
      w->setValue(v);
      QObject::connect(w, &QDoubleSpinBox::valueChanged, this, [this] { pushSettings(); });
      return w;
    };
    auto ispin = [this](int lo, int hi, int v) {
      auto* w = new QSpinBox;
      w->setRange(lo, hi);
      w->setValue(v);
      QObject::connect(w, &QSpinBox::valueChanged, this, [this] { pushSettings(); });
      return w;
    };
    downscale = dspin(1.0, 16.0, 0.5, st.downscale);
    downscale->setEnabled(!st.downscale_auto);
    downscaleAuto = new QCheckBox(T("gui.advanced.downscale_auto"));
    downscaleAuto->setChecked(st.downscale_auto);
    QObject::connect(downscaleAuto, &QCheckBox::toggled, this, [this](bool on) {
      downscale->setEnabled(!on);
      pushSettings();
    });
    auto* downscaleCell = new QWidget;
    auto* dl = new QHBoxLayout(downscaleCell);
    dl->setContentsMargins(0, 0, 0, 0);
    dl->addWidget(downscaleAuto);
    dl->addWidget(downscale);
    inliers = ispin(4, 200, st.min_inliers);
    sharpen = dspin(1.0, 20.0, 1.0, st.sharpen);
    compression = combo(2, st.compression);
    interp = combo(3, st.interpolation);
    jobs = ispin(1, 64, st.jobs);
    jobs->setToolTip(QStringLiteral("1 … %1").arg(cpu_count()));
    const std::pair<const char*, QWidget*> cells[] = {
        {"gui.advanced.downscale_label", downscaleCell},
        {"gui.advanced.min_inliers_label", inliers},
        {"gui.advanced.sharpen_label", sharpen},
        {"gui.advanced.compression_label", compression},
        {"gui.advanced.interpolation_label", interp},
        {"gui.advanced.jobs_label", jobs},
    };
    for (int i = 0; i < 6; ++i) {
      al->addWidget(new QLabel(T(cells[i].first)), i / 3, (i % 3) * 2);
      al->addWidget(cells[i].second, i / 3, (i % 3) * 2 + 1);
    }
    al->setColumnStretch(6, 1);
    auto setAdv = [this](bool on) {
      advPanel->setVisible(on);
      advToggle->setArrowType(on ? Qt::DownArrow : Qt::RightArrow);
    };
    QObject::connect(advToggle, &QToolButton::toggled, this, setAdv);
    advToggle->setChecked(advOpen);
    setAdv(advOpen);
    sl->addWidget(advPanel);
    root->addWidget(settingsBox);
    lockWhileRunning << settingsBox;

    auto* out = new QHBoxLayout;
    out->addWidget(new QLabel(T("gui.output.label")));
    output = new QLineEdit(qs(backend->output()));
    QObject::connect(output, &QLineEdit::textEdited, this,
                     [this](const QString& t) { backend->set_output(rs(t)); });
    out->addWidget(output, 1);
    auto* browse = new QPushButton(T("gui.output.browse_button"));
    QObject::connect(browse, &QPushButton::clicked, this, [this] {
      QString p = QFileDialog::getSaveFileName(this, T("gui.dialog.save_as_title"),
                                               qs(backend->output_suggestion()),
                                               "TIFF (*.tiff *.tif)");
      if (!p.isEmpty()) {
        backend->set_output(rs(p));
        output->setText(p);
      }
    });
    out->addWidget(browse);
    lockWhileRunning << output << browse;
    root->addLayout(out);

    auto* act = new QHBoxLayout;
    stitchBtn = new QPushButton;
    stitchBtn->setDefault(true);
    QObject::connect(stitchBtn, &QPushButton::clicked, this, [this] {
      if (backend->running()) {
        backend->cancel();
      } else if (backend->start()) {
        logView->clear();
        haveResult = false;
        tabs->setCurrentIndex(0);
      }
      poll();
    });
    act->addWidget(stitchBtn);
    progress = new QProgressBar;
    progress->setTextVisible(false);
    progress->setRange(0, 1000);
    act->addWidget(progress, 1);
    status = new QLabel;
    act->addWidget(status);
    root->addLayout(act);

    tabs = new QTabWidget;
    logView = new QPlainTextEdit;
    logView->setReadOnly(true);
    logView->setMinimumHeight(220);
    logView->setFont(QFontDatabase::systemFont(QFontDatabase::FixedFont));
    logView->setPlainText(qs(backend->log()).trimmed());
    tabs->addTab(logView, T("gui.notebook.log_tab"));
    auto* res = new QScrollArea;
    res->setWidgetResizable(true);
    auto* inner = new QWidget;
    auto* rl = new QVBoxLayout(inner);
    resultPaths = new QLabel;
    resultPaths->setTextInteractionFlags(Qt::TextSelectableByMouse);
    rl->addWidget(resultPaths);
    openBtn = new QPushButton(T("gui.result.open_folder_button"));
    QObject::connect(openBtn, &QPushButton::clicked, this, [this] {
      QString err = qs(backend->open_folder());
      if (!err.isEmpty()) QMessageBox::critical(this, T("gui.dialog.result_folder_title"), err);
    });
    rl->addWidget(openBtn, 0, Qt::AlignLeft);
    resultPlaceholder = new QLabel;
    rl->addWidget(resultPlaceholder);
    resultImage = new QLabel;
    resultImage->setAlignment(Qt::AlignLeft | Qt::AlignTop);
    rl->addWidget(resultImage);
    rl->addStretch(1);
    res->setWidget(inner);
    tabs->addTab(res, T("gui.notebook.result_tab"));
    tabs->setCurrentIndex(prevTab);
    root->addWidget(tabs, 1);

    setCentralWidget(central);  // deletes the previous one
    building = false;
    syncRows();
    syncControls();
    syncResult();
  }

  void syncRows() {
    QStringList items;
    for (const rust::String& s : backend->files()) items << qs(s);
    for (auto it = rowItems.begin(); it != rowItems.end();) {
      if (!items.contains(it.key())) {
        delete listw->takeItem(listw->row(it.value()));
        thumbLabels.remove(it.key());
        it = rowItems.erase(it);
      } else {
        ++it;
      }
    }
    for (const QString& p : items) {
      if (rowItems.contains(p)) continue;
      auto* row = new QWidget;
      auto* lay = new QHBoxLayout(row);
      lay->setContentsMargins(6, 4, 6, 4);
      auto* thumb = new QLabel;
      thumb->setFixedSize(thumb_width(), thumb_height());
      thumb->setAlignment(Qt::AlignCenter);
      if (thumbs.contains(p)) thumb->setPixmap(thumbs[p]);
      lay->addWidget(thumb);
      auto* name = new QLabel(QFileInfo(p).fileName());
      name->setToolTip(p);
      lay->addWidget(name, 1);
      auto* rm = new QToolButton;
      rm->setText(QStringLiteral("✕"));
      rm->setToolTip(T("gui.list.remove_tooltip"));
      QObject::connect(rm, &QToolButton::clicked, this, [this, p] {
        // The button dies with its row: finish this click first.
        QMetaObject::invokeMethod(
            this,
            [this, p] {
              backend->remove(rs(p));
              thumbs.remove(p);
              syncRows();
            },
            Qt::QueuedConnection);
      });
      lay->addWidget(rm);
      auto* item = new QListWidgetItem;
      item->setSizeHint(row->sizeHint());
      listw->addItem(item);
      listw->setItemWidget(item, row);
      rowItems[p] = item;
      thumbLabels[p] = thumb;
    }
    dropHint->setVisible(items.isEmpty());
    countLabel->setText(qs(backend->count_text()));
  }

  // The line about a new version, above the toolbar.
  void syncUpdateBar() {
    const QString text = qs(backend->update_text());
    const auto buttons = backend->update_buttons();
    QString now = text;
    for (const UpdateBtn& b : buttons) now += '\n' + qs(b.label) + (b.enabled ? '+' : '-');
    if (now == updateShown) return;
    updateShown = now;
    auto* lay = updateBar->layout();
    // Later: one of these buttons may be in the middle of its click.
    while (QLayoutItem* item = lay->takeAt(0)) {
      if (item->widget()) {
        item->widget()->hide();
        item->widget()->deleteLater();
      }
      delete item;
    }
    updateBar->setVisible(!text.isEmpty());
    if (text.isEmpty()) return;
    auto* label = new QLabel("<b>" + text.toHtmlEscaped() + "</b>");
    label->setWordWrap(true);
    label->setSizePolicy(QSizePolicy::Expanding, QSizePolicy::Preferred);
    lay->addWidget(label);
    for (const UpdateBtn& b : buttons) {
      auto* w = new QPushButton(qs(b.label));
      w->setEnabled(b.enabled);
      QObject::connect(w, &QPushButton::clicked, this,
                       [this, id = b.id] { backend->update_action(id); });
      lay->addWidget(w);
    }
  }

  void syncControls() {
    syncUpdateBar();
    const bool running = backend->running();
    for (QWidget* w : lockWhileRunning) w->setEnabled(!running);
    listw->setEnabled(!running);
    stitchBtn->setText(running ? T("gui.action.cancel_button") : T("gui.action.stitch_button"));
    stitchBtn->setEnabled(!(running && backend->cancelling()));
    progress->setValue(int(backend->progress() * 1000));
    status->setText(qs(backend->status()));
    QString out = qs(backend->output());
    if (output->text() != out) output->setText(out);
  }

  void syncResult() {
    rust::Vec<rust::String> written = backend->written();
    const bool has = !written.empty();
    resultPaths->setVisible(has);
    openBtn->setVisible(has);
    if (has) resultPaths->setText(qs(backend->saved_text()));
    if (has && haveResult && resultOk) {
      resultImage->setPixmap(resultPix);
      resultImage->setVisible(true);
      resultPlaceholder->setVisible(false);
    } else {
      resultImage->setVisible(false);
      resultPlaceholder->setVisible(!has || haveResult);
      resultPlaceholder->setText(has ? T("gui.result.preview_failed") : T("gui.result.placeholder"));
    }
  }
};

int argc_storage = 1;
char argv0[] = "flatstitch-qt";
char* argv_storage[] = {argv0, nullptr};

}  // namespace

bool probe() {
  // Qt aborts the process when no platform plugin can start; answer the
  // obvious case (no display at all) cleanly. Anything else that fails
  // still ends the probe with a non-zero code, as the launcher expects.
  if (qEnvironmentVariableIsEmpty("DISPLAY") && qEnvironmentVariableIsEmpty("WAYLAND_DISPLAY") &&
      qEnvironmentVariableIsEmpty("QT_QPA_PLATFORM"))
    return false;
  QApplication app(argc_storage, argv_storage);
  return QGuiApplication::primaryScreen() != nullptr;
}

void wake() {
  if (g_wake_pending.exchange(true)) return;
  if (auto* app = QCoreApplication::instance()) {
    QMetaObject::invokeMethod(
        app,
        [] {
          if (g_window) g_window->poll();
          else g_wake_pending = false;
        },
        Qt::QueuedConnection);
  } else {
    g_wake_pending = false;
  }
}

int run(rust::Box<Backend> backend, rust::Vec<rust::String> initial) {
  QApplication app(argc_storage, argv_storage);
  QApplication::setApplicationName("flatstitch");
  QApplication::setDesktopFileName("flatstitch");
  Window w(std::move(backend));
  g_window = &w;
  w.show();
  QStringList paths;
  for (const rust::String& s : initial) paths << qs(s);
  w.addPaths(paths);
  w.checkUpdatesOnStart();
  // Thumbnails requested before the event loop: make sure they are seen.
  g_wake_pending = false;
  wake();
  int code = app.exec();
  g_window = nullptr;
  return code;
}

}  // namespace fsqt
