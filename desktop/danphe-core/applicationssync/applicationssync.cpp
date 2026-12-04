// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "applicationssync.h"

#include "base/desktop_entry.h"
#include "base/file.h"
#include "base/uuid.h"

#include <algorithm>
#include <cerrno>
#include <climits>
#include <cstring>
#include <dirent.h>
#include <fcntl.h>
#include <filesystem>
#include <grp.h>
#include <map>
#include <set>
#include <sys/stat.h>
#include <unistd.h>

namespace fs = std::filesystem;
namespace base = danphe::base;

namespace applications_sync {

// Links on their way in; one left behind by a run that stopped is removed by
// the next, as a link of the tool's own that nothing wants.
static constexpr char kTemporaryPrefix[] = ".danphe-sync-";

namespace {

class Fd
{
public:
    explicit Fd(int value)
        : value(value)
    {
    }
    ~Fd()
    {
        if (value >= 0)
            ::close(value);
    }
    Fd(const Fd &) = delete;
    Fd &operator=(const Fd &) = delete;

    int value;
};

} // namespace

bool isUtility(const std::vector<std::string> &categories, const std::string &fileName)
{
    // The screenshot tool's entry only says Utility; it is a system tool all
    // the same.
    if (fileName == "danphe-screenshot.desktop")
        return true;
    // Settings is opened every day; any other settings tool, such as the
    // input methods', sets up a part of the system and is a system tool.
    if (fileName == "danphe-settings.desktop")
        return false;
    const auto has = [&categories](const char *category) {
        return std::find(categories.begin(), categories.end(), category) != categories.end();
    };
    if (has("Settings"))
        return true;
    // The file manager, the App Store and the browser say System too, but
    // people open them every day.
    return has("System") && !has("FileManager") && !has("PackageManager") && !has("WebBrowser");
}

std::vector<Link> wantedLinks(const Paths &paths)
{
    std::vector<Link> links;
    std::set<std::string> seen;
    for (const std::string &directory : paths.entryDirectories) {
        const fs::path root = fs::path(directory).lexically_normal();
        std::error_code error;
        if (!fs::is_directory(root, error))
            continue;

        std::vector<fs::path> files;
        for (auto it = fs::recursive_directory_iterator(root, fs::directory_options::skip_permission_denied, error);
             it != fs::recursive_directory_iterator(); it.increment(error)) {
            if (error)
                break;
            if (it->path().extension() == ".desktop" && it->is_regular_file(error))
                files.push_back(it->path().lexically_normal());
        }
        std::sort(files.begin(), files.end());

        for (const fs::path &path : files) {
            std::string id = path.lexically_relative(root).string();
            std::replace(id.begin(), id.end(), '/', '-');
            id.resize(id.size() - 8);
            if (seen.contains(id))
                continue;
            const std::optional<std::string> contents = base::file::read(path.string());
            if (!contents)
                continue;
            // Root has no language of its own; the names are not used.
            const std::optional<base::DesktopEntry> entry = base::DesktopEntry::parse(id, path.string(), *contents, "C");
            if (!entry)
                continue;
            // A hidden entry still takes its id from the entries after it.
            seen.insert(id);
            // What the launchpad shows: programs for a terminal stay out.
            if (!entry->shouldShow(base::DesktopEntry::currentDesktops()) || entry->terminal)
                continue;
            const std::string name = id + ".desktop";
            links.push_back(
                    {isUtility(entry->categories, name) ? std::string(kUtilities) + '/' + name : name, path.string()});
        }
    }
    std::sort(links.begin(), links.end(), [](const Link &a, const Link &b) { return a.name < b.name; });
    return links;
}

// What a link at `name` in the folder `directory` points to, made absolute,
// when it is a link to a desktop entry of the system: one of the tool's own.
static std::optional<std::string> ownLinkTarget(int directory, const std::string &name,
                                                const std::string &directoryPath,
                                                const std::vector<fs::path> &entryDirectories)
{
    struct stat st;
    if (::fstatat(directory, name.c_str(), &st, AT_SYMLINK_NOFOLLOW) != 0 || !S_ISLNK(st.st_mode))
        return std::nullopt;
    char buffer[PATH_MAX];
    const ssize_t length = ::readlinkat(directory, name.c_str(), buffer, sizeof(buffer));
    if (length <= 0 || size_t(length) >= sizeof(buffer))
        return std::nullopt;
    fs::path target(std::string(buffer, size_t(length)));
    if (target.is_relative())
        target = fs::path(directoryPath) / target;
    target = target.lexically_normal();
    if (target.extension() != ".desktop")
        return std::nullopt;
    const std::string text = target.string();
    for (const fs::path &root : entryDirectories) {
        const std::string prefix = root.string() + '/';
        if (text.starts_with(prefix))
            return text;
    }
    return std::nullopt;
}

static std::string temporaryName()
{
    std::string id = base::Uuid::generate().toString();
    std::erase(id, '-');
    return kTemporaryPrefix + id;
}

// The links of one folder, by name; the folder is held open, so a link is
// never made through a folder that was swapped for something else.
struct Folder
{
    std::string path;
    // Inside the Applications folder: "" or "Utilities/".
    std::string prefix;
    int fd = -1;
};

static void removeUnwanted(const Folder &folder, const std::map<std::string, std::string> &wanted,
                           const std::vector<fs::path> &entryDirectories, Changes *changes)
{
    const int duplicate = ::openat(folder.fd, ".", O_RDONLY | O_DIRECTORY | O_CLOEXEC);
    if (duplicate < 0) {
        changes->errors.push_back(folder.path + ": " + std::strerror(errno));
        return;
    }
    DIR *listing = ::fdopendir(duplicate);
    if (!listing) {
        ::close(duplicate);
        changes->errors.push_back(folder.path + ": " + std::strerror(errno));
        return;
    }
    std::vector<std::string> names;
    while (const dirent *entry = ::readdir(listing)) {
        const std::string name = entry->d_name;
        if (name != "." && name != "..")
            names.push_back(name);
    }
    ::closedir(listing);

    for (const std::string &name : names) {
        const std::optional<std::string> target = ownLinkTarget(folder.fd, name, folder.path, entryDirectories);
        if (!target)
            continue;
        // A wanted name pointing elsewhere is replaced in place, without a
        // moment in which it is missing.
        if (!name.starts_with(kTemporaryPrefix) && wanted.contains(folder.prefix + name))
            continue;
        if (::unlinkat(folder.fd, name.c_str(), 0) != 0 && errno != ENOENT) {
            changes->errors.push_back(folder.path + '/' + name + ": " + std::strerror(errno));
            continue;
        }
        if (!name.starts_with(kTemporaryPrefix))
            changes->removed.push_back(folder.prefix + name);
    }
}

// Adds the link, or points the tool's own link of that name at the target.
static void place(const Folder &folder, const std::string &name, const std::string &target,
                  const std::vector<fs::path> &entryDirectories, Changes *changes)
{
    struct stat st;
    const bool exists = ::fstatat(folder.fd, name.c_str(), &st, AT_SYMLINK_NOFOLLOW) == 0;
    if (exists) {
        const std::optional<std::string> current = ownLinkTarget(folder.fd, name, folder.path, entryDirectories);
        // Someone's own item of that name stays.
        if (!current || *current == target)
            return;
    }

    const std::string temporary = temporaryName();
    if (::symlinkat(target.c_str(), folder.fd, temporary.c_str()) != 0) {
        changes->errors.push_back(folder.path + '/' + name + ": " + std::strerror(errno));
        return;
    }
    // A new name never takes the place of an item that appeared meanwhile.
    const int result = exists ? ::renameat(folder.fd, temporary.c_str(), folder.fd, name.c_str())
                              : ::renameat2(folder.fd, temporary.c_str(), folder.fd, name.c_str(), RENAME_NOREPLACE);
    if (result != 0) {
        const int code = errno;
        ::unlinkat(folder.fd, temporary.c_str(), 0);
        if (code != EEXIST)
            changes->errors.push_back(folder.path + '/' + name + ": " + std::strerror(code));
        return;
    }
    changes->added.push_back(folder.prefix + name);
}

// Opens Utilities, making it when it is missing: the group's to change, as the
// Applications folder is, whose default access list it takes on. -1 when
// something else has the name.
static int openUtilities(int folder, const std::string &path, const std::string &group, Changes *changes)
{
    if (::mkdirat(folder, kUtilities, 02775) == 0) {
        Fd made(::openat(folder, kUtilities, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC));
        if (made.value < 0) {
            changes->errors.push_back(path + ": " + std::strerror(errno));
            return -1;
        }
        if (::geteuid() == 0) {
            struct group entry;
            struct group *found = nullptr;
            std::vector<char> buffer(16384);
            if (::getgrnam_r(group.c_str(), &entry, buffer.data(), buffer.size(), &found) != 0 || !found
                || ::fchown(made.value, 0, found->gr_gid) != 0)
                changes->errors.push_back(path + ": cannot give it to the group " + group);
        }
        // After the owner, whose change may clear the set-group-ID bit; the
        // mode given to mkdir went through the umask.
        if (::fchmod(made.value, 02775) != 0)
            changes->errors.push_back(path + ": " + std::strerror(errno));
        const int fd = made.value;
        made.value = -1;
        return fd;
    }
    if (errno != EEXIST) {
        changes->errors.push_back(path + ": " + std::strerror(errno));
        return -1;
    }
    const int fd = ::openat(folder, kUtilities, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
    if (fd < 0)
        changes->errors.push_back(path + ": " + std::strerror(errno == ELOOP ? ENOTDIR : errno));
    return fd;
}

Changes sync(const Paths &paths)
{
    Changes changes;
    std::vector<fs::path> entryDirectories;
    for (const std::string &directory : paths.entryDirectories)
        entryDirectories.push_back(fs::path(directory).lexically_normal());

    Fd root(::open(paths.folder.c_str(), O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC));
    if (root.value < 0) {
        changes.errors.push_back(paths.folder + ": " + std::strerror(errno));
        return changes;
    }
    const std::string utilitiesPath = paths.folder + '/' + kUtilities;
    Fd utilities(openUtilities(root.value, utilitiesPath, paths.group, &changes));

    // Without Utilities, its applications show with the others.
    std::map<std::string, std::string> wanted;
    const std::string utilitiesPrefix = std::string(kUtilities) + '/';
    for (const Link &link : wantedLinks(paths)) {
        std::string name = link.name;
        if (utilities.value < 0 && name.starts_with(utilitiesPrefix))
            name.erase(0, utilitiesPrefix.size());
        wanted.emplace(name, link.target);
    }

    std::vector<Folder> folders = {{paths.folder, {}, root.value}};
    if (utilities.value >= 0)
        folders.push_back({utilitiesPath, utilitiesPrefix, utilities.value});

    for (const Folder &folder : folders)
        removeUnwanted(folder, wanted, entryDirectories, &changes);

    for (const auto &[name, target] : wanted) {
        const bool inUtilities = name.starts_with(utilitiesPrefix);
        const Folder &folder = inUtilities ? folders.back() : folders.front();
        place(folder, inUtilities ? name.substr(utilitiesPrefix.size()) : name, target, entryDirectories, &changes);
    }
    return changes;
}

} // namespace applications_sync
