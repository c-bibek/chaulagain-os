// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <map>
#include <string>
#include <string_view>

namespace store::dpkg {

inline constexpr const char* kStatusPath = "/var/lib/dpkg/status";

// The version of every package dpkg's status file lists as installed, by
// name. A package installed for several architectures counts with its
// newest version; one only unpacked, half-installed or removed is left out.
std::map<std::string, std::string> installedVersions(std::string_view status);

} // namespace store::dpkg
