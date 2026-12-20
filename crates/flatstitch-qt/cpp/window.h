// C++ half of flatstitch-qt: Qt 6 Widgets. Declarations used by the
// cxx bridge in src/qt.rs. No Q_OBJECT: signals are connected to
// lambdas, so neither moc nor QML is needed.
#pragma once

#include "rust/cxx.h"

namespace fsqt {

struct Backend;

int run(rust::Box<Backend> backend, rust::Vec<rust::String> initial);
bool probe();
void wake();

}  // namespace fsqt
