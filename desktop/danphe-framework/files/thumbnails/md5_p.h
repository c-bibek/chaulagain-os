// SPDX-FileCopyrightText: 2026 Reion Wong <reionwong@gmail.com>
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <string>
#include <string_view>

namespace danphe::files::internal {

// RFC 1321 MD5 in lower-case hex, which names thumbnail cache entries.
std::string md5Hex(std::string_view data);

} // namespace danphe::files::internal
