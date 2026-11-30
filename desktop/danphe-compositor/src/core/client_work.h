// Copyright 2026 Reion Wong <reionwong@gmail.com>
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

#ifndef DANPHE_CORE_CLIENT_WORK_H_
#define DANPHE_CORE_CLIENT_WORK_H_

namespace danphe::core {

// Scene changes made inside the scope are the clients' work, not the compositor's.
class ClientWorkScope
{
public:
    ClientWorkScope() { ++s_depth; }
    ~ClientWorkScope() { --s_depth; }

    ClientWorkScope(const ClientWorkScope &) = delete;
    ClientWorkScope &operator=(const ClientWorkScope &) = delete;

    static bool active() { return s_depth > 0; }

private:
    static inline int s_depth = 0;
};

} // namespace danphe::core

#endif // DANPHE_CORE_CLIENT_WORK_H_
