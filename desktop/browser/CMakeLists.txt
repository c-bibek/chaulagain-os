# SPDX-FileCopyrightText: 2026 Chaulagain OS
# SPDX-License-Identifier: BSD-3-Clause

cmake_minimum_required(VERSION 3.16)

project(danphe-browser VERSION 1.0 LANGUAGES NONE)

include(GNUInstallDirs)

# The launcher, its menu entry and its icon.
install(PROGRAMS danphe-browser DESTINATION ${CMAKE_INSTALL_BINDIR})
install(FILES danphe-browser.desktop DESTINATION ${CMAKE_INSTALL_DATADIR}/applications)
install(FILES danphe-browser.svg DESTINATION ${CMAKE_INSTALL_DATADIR}/icons/hicolor/scalable/apps)

# Chromium reads its policies from /etc/chromium whatever the prefix: the
# recommended ones are defaults a user can change, the managed ones are kept.
set(DANPHE_BROWSER_POLICIES /etc/chromium/policies CACHE PATH "Where Chromium reads its policies")
install(FILES policies/recommended.json DESTINATION ${DANPHE_BROWSER_POLICIES}/recommended RENAME danphe-browser.json)
install(FILES policies/managed.json DESTINATION ${DANPHE_BROWSER_POLICIES}/managed RENAME danphe-browser.json)
