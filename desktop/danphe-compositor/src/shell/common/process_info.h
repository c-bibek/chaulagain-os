// Copyright 2026 Reion Wong <reionwong@gmail.com>
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

#ifndef DANPHE_SHELL_COMMON_PROCESS_INFO_H_
#define DANPHE_SHELL_COMMON_PROCESS_INFO_H_

#include <cstdint>
#include <string>

namespace danphe::shell {

struct ProcessCommand {
    std::string program;
    std::string name;
};

// Empty when /proc cannot say; a script started through its shebang reports the
// script, not the interpreter.
ProcessCommand processCommand(int64_t pid);

// The parent process, or 0.
int64_t parentProcess(int64_t pid);

} // namespace danphe::shell

#endif // DANPHE_SHELL_COMMON_PROCESS_INFO_H_
