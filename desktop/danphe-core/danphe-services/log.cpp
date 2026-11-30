// SPDX-FileCopyrightText: 2026 Reion Wong <reionwong@gmail.com>
// SPDX-License-Identifier: BSD-3-Clause

#include "log.h"

namespace services {

const danphe::base::LogCategory &log()
{
    static const danphe::base::LogCategory category("danphe.services");
    return category;
}

} // namespace services
