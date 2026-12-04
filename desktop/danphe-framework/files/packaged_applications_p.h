// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <cstdint>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

#include "danphe/files/operation_context.h"

namespace danphe::files::internal {

// The applications the Applications folder shows for installed packages: a
// link the system keeps there, in the folder itself or in its Utilities
// folder, to a desktop entry a package brought. Moving one to the Trash
// removes its package, and the Trash keeps a record of it instead, a desktop
// file Put Back installs the package again from.
namespace packaged_applications {

// Where the system keeps what these rely on; tests point them at folders of
// their own.
struct Locations
{
    // The desktop entries of the system, which the links point into.
    std::vector<std::string> entryDirectories = {"/usr/local/share/applications", "/usr/share/applications"};
    // Icon themes, and the plain icons beside them.
    std::string icons = "/usr/share/icons";
    std::string pixmaps = "/usr/share/pixmaps";
    // A trashed application's icon, kept while its record is in the Trash;
    // empty for ~/.cache/danphe/trashed-applications.
    std::string iconCache;
};

const Locations& locations();
void setLocations(Locations locations);
std::string iconCacheFolder();

// What a removal or an installation came to.
enum class Outcome {
    Done,
    // The administrator did not agree, or the password prompt was closed.
    Cancelled,
    // Other installed packages need the package; nothing was removed.
    NeededByOthers,
    Failed,
};

struct PackageDetails
{
    std::string version;
    // dpkg's Installed-Size, in KiB; 0 when not known.
    uint64_t installedSize = 0;
};

// The package system and the session, as the decisions here use them.
class Backend
{
public:
    virtual ~Backend() = default;

    // The package the file came with; empty when none.
    virtual std::string owner(const std::string& path) = 0;
    // Whether the system cannot do without the package: Danphe ships it, or
    // the package system says it is essential or required.
    virtual bool isBuiltIn(const std::string& package) = 0;
    // Whether the application with this desktop id is open.
    virtual bool isRunning(const std::string& id) = 0;
    virtual PackageDetails details(const std::string& package) = 0;
    // Each may wait for an administrator's password.
    virtual Outcome remove(const std::string& package, OperationContext& ctx) = 0;
    virtual Outcome install(const std::string& package, OperationContext& ctx) = 0;
};

// dpkg, PackageKit and the session's AppRuntime.
std::unique_ptr<Backend> systemBackend();
Backend& backend();
// Tests' own; null brings the system's back.
void setBackend(std::unique_ptr<Backend> backend);

struct Application
{
    // In the Applications folder or its Utilities folder.
    std::string link;
    // The desktop entry it points to, inside a system entry directory.
    std::string entry;
    // The desktop id without ".desktop", as AppRuntime knows the application.
    std::string id;
};

// The application at path, when it is one: a link of the system's in the
// Applications folder.
std::optional<Application> find(const std::string& path);

// Removes the application's package, unless Danphe needs it, the application
// is open or other packages need it; throws a Failure saying which, ECANCELED
// when the administrator did not agree. The contents of its record for the
// Trash otherwise.
std::string remove(const Application& application, OperationContext& ctx);

// The package a file of the Trash records, when it is an application's record
// trashed from the Applications folder or its Utilities folder.
std::optional<std::string> recordedPackage(const std::string& record, const std::string& originalPath);

// Installs the recorded package again; throws a Failure when it cannot,
// ECANCELED when the administrator did not agree.
void reinstall(const std::string& package, const std::string& record, OperationContext& ctx);

// The icon file kept for a record of the Trash, which goes with the record;
// empty for any other file.
std::string cachedIcon(const std::string& record);

// The details a record keeps of its package, which is no longer installed,
// and the package's name.
std::optional<PackageDetails> recordedDetails(const std::string& record, std::string* package = nullptr);

// A record's contents: the entry's own text with the package's name and
// details added, and the icon it names swapped for the kept copy.
std::string recordContents(std::string_view entry, const std::string& package, const PackageDetails& details,
                           const std::string& icon);

// An icon by its name: the Danphe theme's, then hicolor's, a scalable one
// before the largest of the others, then a plain icon; empty when none.
std::string findIcon(const std::string& name);

// What dpkg-query -S printed for path: the first package listed for it.
std::string ownerFromSearch(std::string_view output, const std::string& path);
// The package names of dpkg relation fields, without versions, alternatives
// joined in, or architectures.
std::vector<std::string> packageNames(std::string_view relations);

} // namespace packaged_applications

} // namespace danphe::files::internal
