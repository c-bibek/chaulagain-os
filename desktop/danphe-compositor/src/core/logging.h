// Copyright 2026 Reion Wong <reionwong@gmail.com>
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

#ifndef DANPHE_CORE_LOGGING_H_
#define DANPHE_CORE_LOGGING_H_

#include <string_view>

#include "base/logging.h"

namespace danphe::core {

using LogCategory = base::LogCategory;

// Applies `rules` (base::logging::setRules syntax) to every category.
void setLoggingRules(std::string_view rules);

} // namespace danphe::core

extern const danphe::core::LogCategory cfWayland;
extern const danphe::core::LogCategory cfSession;
extern const danphe::core::LogCategory cfDrm;
extern const danphe::core::LogCategory cfRender;
extern const danphe::core::LogCategory cfScene;
extern const danphe::core::LogCategory cfCompositor;
extern const danphe::core::LogCategory cfInput;
extern const danphe::core::LogCategory cfInputTransitions;
extern const danphe::core::LogCategory cfCursorTransitions;

#endif // DANPHE_CORE_LOGGING_H_
