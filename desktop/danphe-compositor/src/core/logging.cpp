// Copyright 2026 Reion Wong <reionwong@gmail.com>
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

#include "core/logging.h"

namespace danphe::core {

void setLoggingRules(std::string_view rules)
{
    base::logging::setRules(rules);
}

} // namespace danphe::core

const danphe::core::LogCategory cfWayland("danphe.wayland");
const danphe::core::LogCategory cfSession("danphe.session");
const danphe::core::LogCategory cfDrm("danphe.drm");
const danphe::core::LogCategory cfRender("danphe.render");
const danphe::core::LogCategory cfScene("danphe.scene");
const danphe::core::LogCategory cfCompositor("danphe.compositor");
const danphe::core::LogCategory cfInput("danphe.input");
const danphe::core::LogCategory cfInputTransitions("danphe.input.transitions");
const danphe::core::LogCategory cfCursorTransitions("danphe.cursor.transitions");
