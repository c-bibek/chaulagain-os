// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "dpkgstatus.h"

#include <vector>

#include "base/strings.h"
#include "debversion.h"

namespace strings = danphe::base::strings;

namespace store::dpkg {

namespace {

struct Stanza
{
    std::string_view package;
    std::string_view status;
    std::string_view version;
};

// "install ok installed": the third word is the package's state.
bool isInstalled(std::string_view status)
{
    const std::vector<std::string> words = strings::splitWhitespace(status);
    return words.size() == 3 && words[2] == "installed";
}

void finish(const Stanza& stanza, std::map<std::string, std::string>& installed)
{
    if (stanza.package.empty() || stanza.version.empty() || !isInstalled(stanza.status))
        return;
    std::string& version = installed[std::string(stanza.package)];
    if (version.empty() || debversion::isNewer(stanza.version, version))
        version = std::string(stanza.version);
}

} // namespace

std::map<std::string, std::string> installedVersions(std::string_view status)
{
    std::map<std::string, std::string> installed;
    Stanza stanza;
    size_t position = 0;
    while (position <= status.size()) {
        size_t end = status.find('\n', position);
        if (end == std::string_view::npos)
            end = status.size();
        std::string_view line = status.substr(position, end - position);
        position = end + 1;
        if (!line.empty() && line.back() == '\r')
            line.remove_suffix(1);

        if (strings::trimmed(line).empty()) {
            finish(stanza, installed);
            stanza = {};
            continue;
        }
        // Continuation lines of multi-line fields.
        if (line.front() == ' ' || line.front() == '\t')
            continue;
        const size_t colon = line.find(':');
        if (colon == std::string_view::npos)
            continue;
        const std::string_view field = line.substr(0, colon);
        const std::string_view value = strings::trimmed(line.substr(colon + 1));
        if (strings::equalsIgnoreAsciiCase(field, "Package"))
            stanza.package = value;
        else if (strings::equalsIgnoreAsciiCase(field, "Status"))
            stanza.status = value;
        else if (strings::equalsIgnoreAsciiCase(field, "Version"))
            stanza.version = value;
    }
    finish(stanza, installed);
    return installed;
}

} // namespace store::dpkg
