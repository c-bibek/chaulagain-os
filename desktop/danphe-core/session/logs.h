// SPDX-FileCopyrightText: 2026 Reion Wong <reionwong@gmail.com>
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "base/logging.h"

inline const danphe::base::LogCategory& sessionLog()
{
    static const danphe::base::LogCategory category("danphe.session");
    return category;
}
