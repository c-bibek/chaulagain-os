// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "base/signal.h"

// Camera stays dark under a light desktop, so the picture is judged against black: every theme the
// desktop applies is taken with its dark colours, its accent, fonts and sizes kept. Keep the
// subscription while the application runs.
[[nodiscard]] danphe::base::Subscription keepDarkAppearance();
