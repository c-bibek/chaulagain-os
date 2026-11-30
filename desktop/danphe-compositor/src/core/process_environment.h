// Copyright 2026 Reion Wong <reionwong@gmail.com>
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

#ifndef DANPHE_CORE_PROCESS_ENVIRONMENT_H_
#define DANPHE_CORE_PROCESS_ENVIRONMENT_H_

#include <string>
#include <vector>

namespace danphe {

std::vector<std::string> childEnvironment();

} // namespace danphe

#endif // DANPHE_CORE_PROCESS_ENVIRONMENT_H_
