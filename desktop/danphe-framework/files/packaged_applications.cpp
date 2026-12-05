// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "packaged_applications_p.h"

#include <algorithm>
#include <cerrno>
#include <climits>
#include <filesystem>
#include <fstream>
#include <mutex>
#include <sys/stat.h>
#include <unistd.h>

#include "applications_folder_p.h"
#include "base/desktop_entry.h"
#include "base/file.h"
#include "base/logging.h"
#include "base/paths.h"
#include "base/strings.h"
#include "danphe/files/error.h"
#include "danphe/files/packaged_application.h"
#include "framework_i18n.h"
#include "path_utils_p.h"
#include "trash_directory_p.h"

namespace fs = std::filesystem;

namespace danphe::files::internal::packaged_applications {

using danphe::framework::tr;
using danphe::i18n::format;

static const base::LogCategory kLog("danphe.files.applications");

static constexpr char kUtilities[] = "Utilities";
static constexpr char kPackageKey[] = "X-Danphe-Package";
static constexpr char kVersionKey[] = "X-Danphe-Package-Version";
static constexpr char kSizeKey[] = "X-Danphe-Package-Installed-Size";
// No desktop entry or record comes near; anything larger is not one.
static constexpr off_t kMaximumRecord = 1024 * 1024;
static constexpr off_t kMaximumIcon = 8 * 1024 * 1024;

static std::mutex s_mutex;

static Locations& locationsStorage()
{
    static Locations stored;
    return stored;
}

const Locations& locations()
{
    return locationsStorage();
}

void setLocations(Locations locations)
{
    locationsStorage() = std::move(locations);
}

std::string iconCacheFolder()
{
    const std::string& folder = locations().iconCache;
    return folder.empty() ? base::paths::cacheHome() + "/danphe/trashed-applications" : folder;
}

static std::unique_ptr<Backend>& backendStorage()
{
    static std::unique_ptr<Backend> stored;
    return stored;
}

Backend& backend()
{
    const std::lock_guard lock(s_mutex);
    std::unique_ptr<Backend>& stored = backendStorage();
    if (!stored)
        stored = systemBackend();
    return *stored;
}

void setBackend(std::unique_ptr<Backend> backend)
{
    const std::lock_guard lock(s_mutex);
    backendStorage() = std::move(backend);
}

// Whether path is a file inside one of the system's entry directories, as
// written or with its links resolved.
static bool isSystemEntry(const std::string& path)
{
    if (!path.ends_with(".desktop"))
        return false;
    for (const std::string& directory : locations().entryDirectories) {
        for (const std::string& root : {cleanPath(directory), canonicalPath(directory)}) {
            if (!root.empty() && path.starts_with(root + '/'))
                return true;
        }
    }
    return false;
}

// Whether the folder is the Applications folder or its Utilities folder.
static bool isApplicationsFolder(const std::string& folder)
{
    const std::string& applications = applications_folder::folder();
    return folder == applications || folder == applications + '/' + kUtilities;
}

std::optional<Application> find(const std::string& path)
{
    const std::string link = absoluteFilePath(path);
    const std::string name = fileNameOf(link);
    struct stat st;
    if (!name.ends_with(".desktop") || name.size() <= 8 || ::lstat(link.c_str(), &st) != 0 || !S_ISLNK(st.st_mode))
        return std::nullopt;
    const std::string folder = canonicalPath(absolutePathOf(link));
    if (!isApplicationsFolder(folder))
        return std::nullopt;

    // The link names the entry in its directory; an entry that is itself a
    // link leads elsewhere, so the link is only resolved when it has to be.
    char buffer[PATH_MAX];
    const ssize_t length = ::readlink(link.c_str(), buffer, sizeof(buffer));
    if (length <= 0 || size_t(length) >= sizeof(buffer))
        return std::nullopt;
    std::string entry(buffer, size_t(length));
    entry = cleanPath(entry.starts_with('/') ? entry : folder + '/' + entry);
    if (!isSystemEntry(entry))
        entry = canonicalPath(link);
    if (entry.empty() || !isSystemEntry(entry) || ::stat(entry.c_str(), &st) != 0 || !S_ISREG(st.st_mode))
        return std::nullopt;

    // By the folder's own path, which Put Back recognises it by.
    return Application{folder + '/' + name, entry, name.substr(0, name.size() - 8)};
}

// A regular file of a size a desktop file can have.
static std::optional<std::string> readSmallFile(const std::string& path, off_t limit)
{
    struct stat st;
    if (::stat(path.c_str(), &st) != 0 || !S_ISREG(st.st_mode) || st.st_size > limit)
        return std::nullopt;
    return base::file::read(path);
}

// Each line of the [Desktop Entry] group, with its key.
template<class Visit>
static void entryLines(std::string_view contents, Visit visit)
{
    bool inEntry = false;
    for (const std::string_view raw : base::strings::splitViews(contents, '\n')) {
        std::string_view line = raw;
        while (!line.empty() && (line.back() == '\r' || line.back() == ' ' || line.back() == '\t'))
            line.remove_suffix(1);
        while (!line.empty() && (line.front() == ' ' || line.front() == '\t'))
            line.remove_prefix(1);
        if (line.starts_with('[')) {
            inEntry = line == "[Desktop Entry]";
            continue;
        }
        if (!inEntry || line.empty() || line.starts_with('#'))
            continue;
        const size_t equals = line.find('=');
        if (equals == std::string_view::npos)
            continue;
        std::string_view key = line.substr(0, equals);
        while (!key.empty() && (key.back() == ' ' || key.back() == '\t'))
            key.remove_suffix(1);
        std::string_view value = line.substr(equals + 1);
        while (!value.empty() && (value.front() == ' ' || value.front() == '\t'))
            value.remove_prefix(1);
        visit(key, value);
    }
}

static std::string entryValue(std::string_view contents, std::string_view wanted)
{
    std::string result;
    bool found = false;
    entryLines(contents, [&](std::string_view key, std::string_view value) {
        if (!found && key == wanted) {
            result = std::string(value);
            found = true;
        }
    });
    return result;
}

// A name as dpkg allows it, so nothing else reaches PackageKit.
static bool isPackageName(std::string_view name)
{
    if (name.size() < 2 || !(base::strings::isAsciiDigit(name.front()) || (name.front() >= 'a' && name.front() <= 'z')))
        return false;
    return std::all_of(name.begin(), name.end(), [](char c) {
        return base::strings::isAsciiDigit(c) || (c >= 'a' && c <= 'z') || c == '+' || c == '-' || c == '.';
    });
}

// The application's name in the session language, for messages.
static std::string displayName(const std::string& id, const std::string& path, std::string_view contents)
{
    const std::optional<base::DesktopEntry> entry = base::DesktopEntry::parse(id, path, contents);
    return entry && !entry->name.empty() ? entry->name : id;
}

std::string recordContents(std::string_view entry, const std::string& package, const PackageDetails& details,
                           const std::string& icon)
{
    std::string result;
    bool inEntry = false;
    bool added = false;
    const auto addKeys = [&] {
        result += std::string(kPackageKey) + '=' + package + '\n';
        if (!details.version.empty())
            result += std::string(kVersionKey) + '=' + details.version + '\n';
        if (details.installedSize)
            result += std::string(kSizeKey) + '=' + std::to_string(details.installedSize) + '\n';
        added = true;
    };

    std::vector<std::string_view> lines = base::strings::splitViews(entry, '\n');
    if (!lines.empty() && lines.back().empty())
        lines.pop_back();
    for (const std::string_view line : lines) {
        std::string_view trimmed = line;
        while (!trimmed.empty() && (trimmed.front() == ' ' || trimmed.front() == '\t'))
            trimmed.remove_prefix(1);
        if (trimmed.starts_with('[')) {
            if (inEntry && !added)
                addKeys();
            inEntry = trimmed.starts_with("[Desktop Entry]");
        } else if (inEntry) {
            std::string_view key = trimmed.substr(0, std::min(trimmed.find('='), trimmed.size()));
            while (!key.empty() && (key.back() == ' ' || key.back() == '\t'))
                key.remove_suffix(1);
            // The record's keys are its own, whatever the entry said.
            if (key.starts_with(kPackageKey))
                continue;
            if (key == "Icon" && !icon.empty()) {
                result += "Icon=" + icon + '\n';
                continue;
            }
        }
        result += line;
        result += '\n';
    }
    if (inEntry && !added)
        addKeys();
    return result;
}

// The size an icon file is drawn at without scaling: a PNG's width, its sized
// folder's number in the theme for other files; 0 when not known.
static int iconSize(const fs::path& path, const fs::path& theme)
{
    if (path.extension() == ".png") {
        std::ifstream file(path, std::ios::binary);
        unsigned char header[24] = {};
        if (file.read(reinterpret_cast<char*>(header), sizeof(header)) && header[1] == 'P' && header[2] == 'N'
            && header[3] == 'G')
            return int(header[16]) << 24 | int(header[17]) << 16 | int(header[18]) << 8 | int(header[19]);
    }
    for (const fs::path& part : path.parent_path().lexically_relative(theme)) {
        const std::string text = part.string();
        int size = 0;
        size_t i = 0;
        while (i < text.size() && base::strings::isAsciiDigit(text[i]))
            size = size * 10 + (text[i++] - '0');
        if (i > 0 && (i == text.size() || text[i] == 'x' || text[i] == '@'))
            return size;
    }
    return 0;
}

static std::string findThemeIcon(const fs::path& theme, const std::string& name)
{
    struct Candidate
    {
        bool scalable = false;
        int size = 0;
        bool vector = false;
        // Not in a folder for screens of more pixels.
        bool plain = false;
        std::string path;
    };
    std::optional<Candidate> best;
    const auto better = [](const Candidate& a, const Candidate& b) {
        return std::tie(a.scalable, a.size, a.vector, a.plain) != std::tie(b.scalable, b.size, b.vector, b.plain)
                ? std::tie(a.scalable, a.size, a.vector, a.plain) > std::tie(b.scalable, b.size, b.vector, b.plain)
                : a.path < b.path;
    };

    std::error_code error;
    for (auto it = fs::recursive_directory_iterator(theme, fs::directory_options::skip_permission_denied, error);
         it != fs::recursive_directory_iterator(); it.increment(error)) {
        if (error)
            break;
        const fs::path& path = it->path();
        if (it->is_directory(error)) {
            if (path.filename().string().starts_with("symbolic"))
                it.disable_recursion_pending();
            continue;
        }
        const std::string extension = path.extension().string();
        if (path.stem() != name || (extension != ".svg" && extension != ".png") || !it->is_regular_file(error))
            continue;
        Candidate candidate;
        candidate.vector = extension == ".svg";
        candidate.size = iconSize(path, theme);
        candidate.plain = path.lexically_relative(theme).string().find('@') == std::string::npos;
        candidate.path = path.string();
        for (const fs::path& part : path.parent_path().lexically_relative(theme))
            candidate.scalable |= candidate.vector && part.string().starts_with("scalable");
        if (!best || better(candidate, *best))
            best = std::move(candidate);
    }
    return best ? best->path : std::string();
}

std::string findIcon(const std::string& name)
{
    if (name.empty() || name.find('/') != std::string::npos)
        return {};
    for (const char* theme : {"Danphe", "hicolor"}) {
        const std::string found = findThemeIcon(fs::path(locations().icons) / theme, name);
        if (!found.empty())
            return found;
    }
    for (const char* extension : {".svg", ".png", ".xpm"}) {
        const std::string path = locations().pixmaps + '/' + name + extension;
        struct stat st;
        if (::stat(path.c_str(), &st) == 0 && S_ISREG(st.st_mode))
            return path;
    }
    return {};
}

// A copy of the application's icon that outlasts the package; empty when it
// has none to keep.
static std::string keepIcon(const std::string& icon, const std::string& id)
{
    const std::string source = icon.starts_with('/') ? icon : findIcon(icon);
    if (source.empty())
        return {};
    const std::optional<std::string> contents = readSmallFile(source, kMaximumIcon);
    const std::string folder = iconCacheFolder();
    if (!contents || !makePath(folder))
        return {};
    const std::string kept = folder + '/' + id + fs::path(source).extension().string();
    if (!base::file::writeAtomically(kept, *contents))
        return {};
    return kept;
}

std::string remove(const Application& application, OperationContext& ctx)
{
    // No path for the progress: the task shows the application by its own
    // name, not its link's file name.
    ctx.checkpoint();
    const std::optional<std::string> contents = readSmallFile(application.entry, kMaximumRecord);
    if (!contents)
        throw Failure(ENOENT, application.link);
    const std::string name = displayName(application.id, application.entry, *contents);

    Backend& packages = backend();
    const std::string package = packages.owner(application.entry);
    if (package.empty() || !isPackageName(package))
        throw Failure(EPERM, {},
                      format(tr("“{name}” can’t be moved to the Trash because it wasn’t installed as a package."),
                             {{"name", name}}));
    if (packages.isBuiltIn(package))
        throw Failure(EPERM, {},
                      format(tr("“{name}” can’t be moved to the Trash because it’s required by Danphe."),
                             {{"name", name}}));
    if (packages.isRunning(application.id))
        throw Failure(EBUSY, {},
                      format(tr("“{name}” can’t be moved to the Trash because it’s open. Quit it, then try again."),
                             {{"name", name}}));

    // What the record keeps has to be read while the package is there.
    const PackageDetails details = packages.details(package);
    const std::string icon = keepIcon(entryValue(*contents, "Icon"), application.id);
    const auto discardIcon = [&icon] {
        if (!icon.empty())
            ::unlink(icon.c_str());
    };

    try {
        ctx.checkpoint();
    } catch (...) {
        discardIcon();
        throw;
    }

    const Outcome outcome = packages.remove(package, ctx);
    if (outcome != Outcome::Done)
        discardIcon();
    switch (outcome) {
    case Outcome::Done:
        break;
    case Outcome::Cancelled:
        throw Failure(ECANCELED, application.link);
    case Outcome::NeededByOthers:
        throw Failure(EBUSY, {},
                      format(tr("“{name}” can’t be moved to the Trash because other apps need it."), {{"name", name}}));
    case Outcome::Failed:
        throw Failure(EIO, {}, format(tr("“{name}” couldn’t be moved to the Trash."), {{"name", name}}));
    }

    CF_INFO(kLog) << "Removed" << package << "for" << application.link;
    // Until the system removes the link, it leads nowhere; taking it out at
    // once is the folder's administrators' privilege.
    struct stat st;
    if (::stat(application.link.c_str(), &st) != 0 && errno == ENOENT)
        ::unlink(application.link.c_str());

    return recordContents(*contents, package, details, icon);
}

std::optional<std::string> recordedPackage(const std::string& record, const std::string& originalPath)
{
    if (originalPath.empty() || !isApplicationsFolder(absolutePathOf(originalPath)) || !record.ends_with(".desktop"))
        return std::nullopt;
    struct stat st;
    if (::lstat(record.c_str(), &st) != 0 || !S_ISREG(st.st_mode))
        return std::nullopt;
    const std::optional<std::string> contents = readSmallFile(record, kMaximumRecord);
    if (!contents)
        return std::nullopt;
    const std::string package = entryValue(*contents, kPackageKey);
    if (!isPackageName(package))
        return std::nullopt;
    return package;
}

void reinstall(const std::string& package, const std::string& record, OperationContext& ctx)
{
    ctx.checkpoint();
    const std::optional<std::string> contents = readSmallFile(record, kMaximumRecord);
    std::string id = fileNameOf(record);
    id.resize(id.size() - std::min<size_t>(id.size(), 8));
    const std::string name = contents ? displayName(id, record, *contents) : id;

    switch (backend().install(package, ctx)) {
    case Outcome::Done:
        CF_INFO(kLog) << "Installed" << package << "again";
        return;
    case Outcome::Cancelled:
        throw Failure(ECANCELED, record);
    case Outcome::NeededByOthers:
    case Outcome::Failed:
        break;
    }
    throw Failure(EIO, {},
                  format(tr("“{name}” couldn’t be put back. Check your internet connection and try again."),
                         {{"name", name}}));
}

std::string cachedIcon(const std::string& record)
{
    if (!record.ends_with(".desktop"))
        return {};
    struct stat st;
    if (::lstat(record.c_str(), &st) != 0 || !S_ISREG(st.st_mode))
        return {};
    const std::optional<std::string> contents = readSmallFile(record, kMaximumRecord);
    if (!contents || entryValue(*contents, kPackageKey).empty())
        return {};
    // Only a file of the cache: a record is a file anyone could have trashed.
    const std::string icon = entryValue(*contents, "Icon");
    if (!icon.starts_with('/') || cleanPath(icon) != icon || absolutePathOf(icon) != cleanPath(iconCacheFolder()))
        return {};
    return icon;
}

std::optional<PackageDetails> recordedDetails(const std::string& record, std::string* package)
{
    const std::optional<std::string> contents = readSmallFile(record, kMaximumRecord);
    const std::string name = contents ? entryValue(*contents, kPackageKey) : std::string();
    if (!isPackageName(name))
        return std::nullopt;
    if (package)
        *package = name;
    PackageDetails details;
    details.version = entryValue(*contents, kVersionKey);
    const std::string size = entryValue(*contents, kSizeKey);
    if (!size.empty() && size.size() < 16 && std::all_of(size.begin(), size.end(), base::strings::isAsciiDigit))
        details.installedSize = std::stoull(size);
    return details;
}

std::string ownerFromSearch(std::string_view output, const std::string& path)
{
    const std::string suffix = ": " + path;
    // A package that diverts the path and ships a file there owns the file
    // the path holds; the diverted package's goes elsewhere.
    const std::string divertedFrom = " from" + suffix;
    std::string_view diverter;
    for (const std::string_view line : base::strings::splitViews(output, '\n')) {
        constexpr std::string_view prefix = "diversion by ";
        if (line.starts_with(prefix) && line.ends_with(divertedFrom))
            diverter = line.substr(prefix.size(), line.size() - prefix.size() - divertedFrom.size());
    }

    for (const std::string_view line : base::strings::splitViews(output, '\n')) {
        if (line.starts_with("diversion by ") || !line.ends_with(suffix))
            continue;
        std::string first;
        for (std::string_view package : base::strings::splitViews(line.substr(0, line.size() - suffix.size()), ',')) {
            // "name:architecture" for packages of more than one architecture.
            package = base::strings::trimmed(package.substr(0, std::min(package.find(':'), package.size())));
            if (package.empty())
                continue;
            if (!diverter.empty() && package == diverter)
                return std::string(package);
            if (first.empty())
                first = package;
        }
        // Several packages may share a file; the first one is taken.
        if (!first.empty())
            return first;
    }
    return {};
}

std::vector<std::string> packageNames(std::string_view relations)
{
    // Versions, architectures and build profiles are in brackets; the
    // alternatives of a relation count as much as the relations do.
    std::string plain;
    int depth = 0;
    for (const char c : relations) {
        if (c == '(' || c == '[' || c == '<')
            ++depth;
        else if (c == ')' || c == ']' || c == '>')
            depth = std::max(0, depth - 1);
        else if (depth == 0)
            plain += c == '|' || c == '\n' ? ',' : c;
    }

    std::vector<std::string> names;
    for (const std::string_view part : base::strings::splitViews(plain, ',')) {
        // ":any" or an architecture may follow the name.
        std::string_view name = base::strings::trimmed(part);
        name = name.substr(0, std::min(name.find_first_of(" \t:"), name.size()));
        if (!name.empty() && std::find(names.begin(), names.end(), name) == names.end())
            names.emplace_back(name);
    }
    return names;
}

} // namespace danphe::files::internal::packaged_applications

namespace danphe::files {

using namespace internal;

// A file of the home trash that records an application, its package named.
static bool isRecord(const std::string& path)
{
    return path.ends_with(".desktop") && absolutePathOf(path) == cleanPath(homeTrashRoot() + "/files")
            && packaged_applications::recordedDetails(path).has_value();
}

bool isPackagedApplication(const std::string& path)
{
    return packaged_applications::find(path).has_value() || isRecord(path);
}

std::string applicationName(const std::string& path)
{
    std::string id;
    std::string entry;
    if (const auto application = packaged_applications::find(path)) {
        id = application->id;
        entry = application->entry;
    } else if (isRecord(path)) {
        id = fileNameOf(path);
        id.resize(id.size() - 8);
        entry = path;
    } else {
        return {};
    }
    const auto contents = packaged_applications::readSmallFile(entry, packaged_applications::kMaximumRecord);
    return contents ? packaged_applications::displayName(id, entry, *contents) : std::string();
}

std::optional<ApplicationPackage> applicationPackage(const std::string& path)
{
    if (const auto application = packaged_applications::find(path)) {
        auto& packages = packaged_applications::backend();
        ApplicationPackage result;
        result.package = packages.owner(application->entry);
        if (result.package.empty())
            return std::nullopt;
        const packaged_applications::PackageDetails details = packages.details(result.package);
        result.version = details.version;
        result.size = details.installedSize * 1024;
        return result;
    }

    // A record of the Trash names its package itself, and keeps its details:
    // the package system has forgotten them.
    if (!isRecord(path))
        return std::nullopt;
    ApplicationPackage result;
    const auto details = packaged_applications::recordedDetails(path, &result.package);
    if (!details)
        return std::nullopt;
    result.version = details->version;
    result.size = details->installedSize * 1024;
    return result;
}

} // namespace danphe::files
