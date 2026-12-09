// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

// The D-Bus contract between the installer's window, which takes the C++
// common/, and its service, which takes the Rust copy of it: the values on
// the bus and what each side makes of them, written from the C++ side into
// dbus-contract.txt. daemon/tests/contract.rs reads the same file and checks
// the Rust side against it, so a change on either side breaks a test.
//
// To write the file anew after a change meant on both sides:
//   DANPHE_INSTALLER_WRITE_CONTRACT=1 ./installer-tests --gtest_filter='Contract.*'

#include "common/installer.h"
#include "common/partitioning.h"

#include "base/file.h"

#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <functional>
#include <gtest/gtest.h>
#include <string>
#include <unistd.h>
#include <vector>

namespace dbus = danphe::base::dbus;
using namespace installer;

static constexpr uint64_t kGB = 1'000'000'000;

static std::string quote(std::string_view text)
{
    std::string out = "\"";
    for (const char c : text) {
        const auto byte = static_cast<unsigned char>(c);
        if (c == '\\' || c == '"') {
            out += '\\';
            out += c;
        } else if (byte < 0x20 || byte == 0x7f) {
            char escaped[5];
            std::snprintf(escaped, sizeof escaped, "\\x%02x", byte);
            out += escaped;
        } else {
            out += c;
        }
    }
    return out + '"';
}

static std::string join(const std::vector<std::string>& parts)
{
    std::string text;
    for (const std::string& part : parts)
        text += (text.empty() ? "" : ", ") + part;
    return text;
}

// A value with its type: "s:\"x\"", "t:5", "v:b:true", "aa{sv}[...]",
// "{s:\"key\", v:...}" for a dict entry, "(...)" for a struct.
static std::string describe(const dbus::Variant& value)
{
    const std::string& signature = value.signature();
    const std::string code = signature.substr(0, 1);
    const auto number = [&](auto type) { return code + ':' + std::to_string(*value.get<decltype(type)>()); };
    switch (signature.front()) {
    case 'b':
        return std::string("b:") + (*value.get<bool>() ? "true" : "false");
    case 'y':
        return code + ':' + std::to_string(unsigned(*value.get<uint8_t>()));
    case 'n':
        return number(int16_t());
    case 'q':
        return number(uint16_t());
    case 'i':
        return number(int32_t());
    case 'u':
        return number(uint32_t());
    case 'x':
        return number(int64_t());
    case 't':
        return number(uint64_t());
    case 'd': {
        char text[64];
        std::snprintf(text, sizeof text, "d:%.17g", *value.get<double>());
        return text;
    }
    case 's':
        return "s:" + quote(*value.get<std::string>());
    case 'o':
        return "o:" + quote(value.get<dbus::ObjectPath>()->path);
    case 'g':
        return "g:" + quote(value.get<dbus::Signature>()->signature);
    case 'v':
        return "v:" + describe(value.items().front());
    case '{':
        return '{' + describe(value.items()[0]) + ", " + describe(value.items()[1]) + '}';
    case '(': {
        std::vector<std::string> members;
        for (const dbus::Variant& member : value.items())
            members.push_back(describe(member));
        return '(' + join(members) + ')';
    }
    case 'a': {
        if (signature == "ay")
            return "ay:" + quote(value.bytes());
        std::vector<std::string> elements;
        for (const dbus::Variant& element : value.items())
            elements.push_back(describe(element));
        return signature + '[' + join(elements) + ']';
    }
    default:
        return "?" + signature;
    }
}

static std::string describe(const dbus::VariantMap& map)
{
    return describe(dbus::Variant(map));
}

static std::string describe(const std::optional<Options>& options)
{
    if (!options)
        return "none";
    return "disk=" + quote(options->disk) + " fullName=" + quote(options->fullName) + " userName="
            + quote(options->userName) + " password=" + quote(options->password) + " hostName="
            + quote(options->hostName) + " timeZone=" + quote(options->timeZone) + " language="
            + quote(options->language) + " picture=" + quote(options->picture)
            + " partitioning=" + describe(options->partitioning);
}

static std::string describe(const std::optional<PartitionPlan>& plan)
{
    if (!plan)
        return "none";
    std::vector<std::string> partitions;
    for (const PlannedPartition& partition : plan->partitions()) {
        partitions.push_back("{number=" + std::to_string(partition.number) + " start=" + std::to_string(partition.start)
                             + " size=" + std::to_string(partition.size) + " mountPoint=" + quote(partition.mountPoint)
                             + " format=" + (partition.format ? "true" : "false") + " fsType=" + quote(partition.fsType)
                             + " path=" + quote(partition.path) + " label=" + quote(partition.label)
                             + " existingFsType=" + quote(partition.existingFsType) + " type=" + quote(partition.type)
                             + '}');
    }
    std::vector<std::string> deleted;
    for (const int number : plan->deleted())
        deleted.push_back(std::to_string(number));
    std::vector<std::string> erased;
    for (const std::string& path : plan->erasedPartitions())
        erased.push_back(quote(path));
    std::vector<std::string> free;
    for (const PartitionPlan::Region& region : plan->freeRegions())
        free.push_back("{start=" + std::to_string(region.start) + " size=" + std::to_string(region.size) + '}');
    return std::string("newTable=") + (plan->hasNewTable() ? "true" : "false") + " table=" + quote(plan->table())
            + " deleted=[" + join(deleted) + "] partitions=[" + join(partitions) + "] free=[" + join(free)
            + "] erased=[" + join(erased) + "] problem(uefi)=" + quote(plan->problem(true))
            + " problem(bios)=" + quote(plan->problem(false)) + " map=" + describe(plan->toMap());
}

static ExistingPartition existing(int number, std::string path, uint64_t start, uint64_t size, std::string type,
                                  std::string fsType, std::string label)
{
    return {number, std::move(path), start, size, std::move(type), std::move(fsType), std::move(label)};
}

static constexpr char kEsp[] = "c12a7328-f81f-11d2-ba4b-00a0c93ec93b";
static constexpr char kMsr[] = "e3c9e316-0b5c-4db8-817d-f92df00215ae";
static constexpr char kBasicData[] = "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7";
static constexpr char kLinux[] = "0fc63daf-8483-4772-8e79-3d69d8477de4";
static constexpr char kBiosBoot[] = "21686148-6449-6e6f-744e-656564454649";

// The disks the window is shown, as GetLayout sends them.
static std::vector<std::pair<std::string, DiskLayout>> layouts()
{
    std::vector<std::pair<std::string, DiskLayout>> layouts;
    DiskLayout beside {"/dev/sda", 100 * kGB, 512, "gpt", {}};
    beside.partitions = {existing(1, "/dev/sda1", kMiB, 100 * kMiB, kEsp, "vfat", "SYSTEM"),
                          existing(2, "/dev/sda2", 101 * kMiB, 40 * kGB, kBasicData, "ntfs", "Other")};
    layouts.emplace_back("beside", beside);

    DiskLayout nvme {"/dev/nvme0n1", 512 * kGB, 512, "gpt", {}};
    nvme.partitions = {existing(1, "/dev/nvme0n1p1", kMiB, 100 * kMiB, kEsp, "vfat", ""),
                       existing(2, "/dev/nvme0n1p2", 101 * kMiB, 16 * kMiB, kMsr, "", ""),
                       existing(3, "/dev/nvme0n1p3", 117 * kMiB, 250 * kGB, kBasicData, "ntfs", "Données \"C:\"")};
    layouts.emplace_back("nvme", nvme);

    layouts.emplace_back("blank", DiskLayout {"/dev/vda", 50 * kGB, 512, "", {}});
    layouts.emplace_back("small", DiskLayout {"/dev/vdb", 12'300'000'000, 512, "", {}});

    DiskLayout mbr {"/dev/sdb", 64 * kGB, 512, "dos", {}};
    mbr.partitions = {existing(1, "/dev/sdb1", kMiB, 30 * kGB, "83", "ext4", "old-root"),
                      existing(2, "/dev/sdb2", kMiB + 30 * kGB, 2 * kGB, "82", "swap", ""),
                      existing(3, "/dev/sdb3", 33 * kGB, 20 * kGB, "83", "ext4", "data")};
    layouts.emplace_back("mbr", mbr);

    DiskLayout biosGpt {"/dev/loop7", 32 * kGB, 4096, "gpt", {}};
    biosGpt.partitions = {existing(1, "/dev/loop7p1", kMiB, kMiB, kBiosBoot, "", ""),
                          existing(2, "/dev/loop7p2", 2 * kMiB, 20 * kGB, kLinux, "btrfs", "linux")};
    layouts.emplace_back("bios-gpt", biosGpt);
    return layouts;
}

static DiskLayout layoutNamed(const std::string& name)
{
    for (const auto& [layoutName, layout] : layouts()) {
        if (layoutName == name)
            return layout;
    }
    return {};
}

// The plans the window makes, as its partition page edits them.
static std::vector<std::tuple<std::string, std::string, PartitionPlan>> plans()
{
    std::vector<std::tuple<std::string, std::string, PartitionPlan>> plans;
    {
        PartitionPlan plan(layoutNamed("beside"));
        plan.assign(0, "/boot/efi", false, {});
        plan.add(plan.freeRegions().front().start, 30 * kGB, "/", "ext4");
        plan.add(plan.freeRegions().front().start, 8 * kGB, kMountSwap, "swap");
        plans.emplace_back("keep-esp", "beside", plan);
    }
    {
        PartitionPlan plan(layoutNamed("beside"));
        plan.assign(0, "/boot/efi", true, "vfat");
        plan.assign(1, "/home", true, "xfs");
        const PartitionPlan::Region free = plan.freeRegions().back();
        plan.add(free.start, free.size, "/", "btrfs");
        plans.emplace_back("format-other", "beside", plan);
    }
    {
        PartitionPlan plan(layoutNamed("beside"));
        plan.remove(1);
        plan.assign(0, "/boot/efi", false, {});
        plan.add(plan.freeRegions().front().start, 30 * kGB, "/", "btrfs");
        const PartitionPlan::Region free = plan.freeRegions().back();
        plan.add(free.start, free.size, "/home", "ext4");
        plans.emplace_back("delete-other", "beside", plan);
    }
    {
        PartitionPlan plan(layoutNamed("nvme"));
        plan.clearTable();
        plan.add(kMiB, kEspSize, "/boot/efi", "vfat");
        plan.add(plan.freeRegions().front().start, 40 * kGB, "/", "ext4");
        plan.add(plan.freeRegions().front().start, 20 * kGB, "/var", "xfs");
        plans.emplace_back("new-table", "nvme", plan);
    }
    {
        PartitionPlan plan(layoutNamed("nvme"));
        plan.assign(0, "/boot/efi", false, {});
        plan.assign(1, "", false, {});
        plan.assign(2, "/data", true, "ext4");
        plans.emplace_back("unknown-mount", "nvme", plan);
    }
    {
        PartitionPlan plan(layoutNamed("mbr"));
        plan.assign(0, "/", true, "ext4");
        plan.assign(1, kMountSwap, false, {});
        plan.assign(2, "/home", false, {});
        plans.emplace_back("mbr-reuse", "mbr", plan);
    }
    {
        PartitionPlan plan(layoutNamed("mbr"));
        plan.assign(0, "/", true, "ext4");
        plan.add(plan.freeRegions().back().start, kGB, "/boot", "ext4");
        plan.add(plan.freeRegions().back().start, kGB, "/tmp", "ext4");
        plans.emplace_back("mbr-five", "mbr", plan);
    }
    {
        PartitionPlan plan(layoutNamed("bios-gpt"));
        plan.assign(0, kMountBiosBoot, true, "ext4");
        plan.assign(1, "/", true, "ext4");
        plans.emplace_back("bios-gpt-reuse", "bios-gpt", plan);
    }
    {
        PartitionPlan plan(layoutNamed("bios-gpt"));
        plan.assign(0, "/boot", false, {});
        plan.assign(1, "/", false, {});
        plans.emplace_back("kept-root", "bios-gpt", plan);
    }
    {
        PartitionPlan plan(layoutNamed("beside"));
        plan.assign(0, "/boot/efi", false, {});
        plan.add(plan.freeRegions().front().start, 5 * kGB, "/", "ext4");
        plans.emplace_back("small-root", "beside", plan);
    }
    {
        PartitionPlan plan(layoutNamed("blank"));
        plans.emplace_back("no-table", "blank", plan);
    }
    return plans;
}

// A plan's map changed as a caller other than the window might send it.
static std::vector<std::tuple<std::string, std::string, dbus::VariantMap>> tamperedPlans()
{
    std::vector<std::tuple<std::string, std::string, dbus::VariantMap>> tampered;
    const dbus::VariantMap keepEsp = std::get<2>(plans().front()).toMap();
    const auto entries = [](const dbus::VariantMap& map) { return *map.at("partitions").get<std::vector<dbus::VariantMap>>(); };
    const auto changed = [&](std::string name, const std::function<void(dbus::VariantMap&)>& change) {
        dbus::VariantMap map = keepEsp;
        change(map);
        tampered.emplace_back(std::move(name), "beside", map);
    };
    const auto changedEntry = [&](std::string name, size_t index, const std::function<void(dbus::VariantMap&)>& change) {
        changed(std::move(name), [&](dbus::VariantMap& map) {
            std::vector<dbus::VariantMap> list = entries(map);
            change(list[index]);
            map["partitions"] = dbus::Variant(list);
        });
    };
    changed("deleted-unknown", [](dbus::VariantMap& map) { map["deleted"] = dbus::Variant(std::vector<int32_t> {9}); });
    changed("deleted-zero", [](dbus::VariantMap& map) { map["deleted"] = dbus::Variant(std::vector<int32_t> {0}); });
    changed("deleted-as-u", [](dbus::VariantMap& map) { map["deleted"] = dbus::Variant(std::vector<uint32_t> {2}); });
    changed("new-table-as-s", [](dbus::VariantMap& map) { map["newTable"] = dbus::Variant(std::string("true")); });
    changed("partitions-as-s", [](dbus::VariantMap& map) { map["partitions"] = dbus::Variant(std::string("[]")); });
    changed("no-partitions", [](dbus::VariantMap& map) { map.erase("partitions"); });
    changed("missing-existing", [&](dbus::VariantMap& map) {
        std::vector<dbus::VariantMap> list = entries(map);
        list.erase(list.begin());
        map["partitions"] = dbus::Variant(list);
    });
    changed("existing-twice", [&](dbus::VariantMap& map) {
        std::vector<dbus::VariantMap> list = entries(map);
        list.push_back(list.front());
        map["partitions"] = dbus::Variant(list);
    });
    changedEntry("existing-moved", 0, [](dbus::VariantMap& entry) { entry["start"] = dbus::Variant(uint64_t(2 * kMiB)); });
    changedEntry("existing-start-as-u", 0, [](dbus::VariantMap& entry) { entry["start"] = dbus::Variant(uint32_t(kMiB)); });
    changedEntry("existing-format-as-s", 1, [](dbus::VariantMap& entry) {
        entry["format"] = dbus::Variant(std::string("yes"));
        entry["mountPoint"] = dbus::Variant(std::string("/home"));
        entry["fsType"] = dbus::Variant(std::string("ext4"));
    });
    changedEntry("existing-reformatted", 1, [](dbus::VariantMap& entry) {
        entry["format"] = dbus::Variant(true);
        entry["mountPoint"] = dbus::Variant(std::string("/home"));
        entry["fsType"] = dbus::Variant(std::string("ext4"));
    });
    changedEntry("new-unaligned", 2, [](dbus::VariantMap& entry) {
        entry["start"] = dbus::Variant(*entry["start"].get<uint64_t>() + 4096);
    });
    changedEntry("new-over-existing", 2, [](dbus::VariantMap& entry) { entry["start"] = dbus::Variant(uint64_t(50 * kMiB)); });
    changedEntry("new-size-odd", 2, [](dbus::VariantMap& entry) {
        entry["size"] = dbus::Variant(*entry["size"].get<uint64_t>() + 1);
    });
    changedEntry("new-number-as-u", 2, [](dbus::VariantMap& entry) { entry["number"] = dbus::Variant(uint32_t(0)); });
    changedEntry("new-number-missing", 3, [](dbus::VariantMap& entry) { entry.erase("number"); });
    changedEntry("new-bios-boot-with-fs", 3, [](dbus::VariantMap& entry) {
        entry["mountPoint"] = dbus::Variant(std::string(kMountBiosBoot));
    });
    changedEntry("new-huge", 3, [](dbus::VariantMap& entry) { entry["size"] = dbus::Variant(~uint64_t(0)); });
    changedEntry("new-at-end", 3, [](dbus::VariantMap& entry) { entry["start"] = dbus::Variant(~uint64_t(0)); });
    return tampered;
}

static Options sita()
{
    return {"/dev/sda", "Sita Rai", "sita", "secret", "sita-pc", "Asia/Singapore"};
}

// Install's options as the window sends them, and maps other callers might.
static std::vector<std::pair<std::string, dbus::VariantMap>> optionMaps()
{
    std::vector<std::pair<std::string, dbus::VariantMap>> maps;
    maps.emplace_back("erase", toMap(sita()));
    Options full = sita();
    full.fullName = "Zoë Ñúñez-O'Brien";
    full.password = "p@ss wörd:\"x\"\n";
    full.language = "de_DE.UTF-8";
    full.picture = "city-night.jpg";
    full.disk = "/dev/nvme0n1";
    full.partitioning = std::get<2>(plans()[3]).toMap();
    maps.emplace_back("manual", toMap(full));

    const auto changed = [&](std::string name, const std::function<void(dbus::VariantMap&)>& change) {
        dbus::VariantMap map = toMap(sita());
        change(map);
        maps.emplace_back(std::move(name), map);
    };
    for (const char* key : {"disk", "fullName", "userName", "password", "hostName", "timeZone"})
        changed(std::string("without-") + key, [key](dbus::VariantMap& map) { map.erase(key); });
    changed("disk-as-o", [](dbus::VariantMap& map) { map["disk"] = dbus::Variant(dbus::ObjectPath {"/dev/sda"}); });
    changed("disk-as-u", [](dbus::VariantMap& map) { map["disk"] = dbus::Variant(uint32_t(1)); });
    changed("disk-in-v", [](dbus::VariantMap& map) {
        map["disk"] = dbus::Type<dbus::Variant>::toVariant(dbus::Variant(std::string("/dev/sda")));
    });
    changed("language-as-b", [](dbus::VariantMap& map) { map["language"] = dbus::Variant(true); });
    changed("language-empty", [](dbus::VariantMap& map) { map["language"] = dbus::Variant(std::string()); });
    changed("picture-as-as", [](dbus::VariantMap& map) {
        map["picture"] = dbus::Variant(std::vector<std::string> {"a.jpg"});
    });
    changed("partitioning-as-s", [](dbus::VariantMap& map) { map["partitioning"] = dbus::Variant(std::string("{}")); });
    changed("partitioning-as-a{ss}", [](dbus::VariantMap& map) {
        map["partitioning"] = dbus::Variant(std::map<std::string, std::string> {{"newTable", "true"}});
    });
    changed("partitioning-empty", [](dbus::VariantMap& map) { map["partitioning"] = dbus::Variant(dbus::VariantMap()); });
    changed("unknown-keys", [](dbus::VariantMap& map) {
        map["encrypt"] = dbus::Variant(true);
        map["passphrase"] = dbus::Variant(std::string("x"));
    });
    return maps;
}

static void write(const std::string& path, const std::string& contents)
{
    ASSERT_TRUE(danphe::base::file::writeAtomically(path, contents));
}

static std::string contract()
{
    std::string text =
            "# The D-Bus contract between the installer's window (the C++ common/) and\n"
            "# its service (the Rust common crate): the values on the bus and what each\n"
            "# side makes of them. Written by tests/contract_test.cpp from the C++ copy;\n"
            "# daemon/tests/contract.rs checks the Rust copy against it. To write it anew:\n"
            "#   DANPHE_INSTALLER_WRITE_CONTRACT=1 ./installer-tests --gtest_filter='Contract.*'\n"
            "# Values carry their D-Bus type: s:\"text\", t:5, v:<value>, a{sv}[{key, value}].\n\n";
    const auto line = [&text](const std::string& kind, const std::string& name, const std::string& value) {
        text += kind + ' ' + name + ": " + value + '\n';
    };

    line("name", "service", kService);
    line("name", "path", kPath);
    line("name", "interface", kInterface);
    line("stages", "order", join({kStagePrepare, kStageCopy, kStageConfigure, kStageBootloader, kStageFinish}));
    line("mount-points", "order", join(mountPoints()));
    line("file-systems", "order", join(fileSystems()));
    line("size", "mib", std::to_string(kMiB));
    line("size", "minimum-disk", std::to_string(kMinimumDiskSize));
    line("size", "minimum-root", std::to_string(kMinimumRootSize));
    line("size", "minimum-esp", std::to_string(kMinimumEspSize));
    line("size", "esp", std::to_string(kEspSize));
    for (const char* mountPoint : {"/", "/boot/efi", "/home", "/boot", "/var", "swap", "bios-boot", ""})
        line("partition-type", quote(mountPoint), partitionType(mountPoint));
    text += '\n';

    // GetLayout's answer, and what the window reads from it.
    for (const auto& [name, layout] : layouts()) {
        const dbus::VariantMap map = toMap(layout);
        line("layout", name, describe(map));
        const std::optional<DiskLayout> back = layoutFromMap(map);
        line("layout-read", name, back && toMap(*back) == map ? "same" : "differs");
    }
    {
        dbus::VariantMap noSize = toMap(layoutNamed("beside"));
        noSize["size"] = dbus::Variant(uint32_t(1));
        line("layout-read", "size-as-u", layoutFromMap(noSize) ? "read" : "none");
        dbus::VariantMap noSector = toMap(layoutNamed("beside"));
        noSector.erase("sectorSize");
        line("layout-read", "without-sectorSize",
             layoutFromMap(noSector) ? describe(toMap(*layoutFromMap(noSector))) : "none");
    }
    text += '\n';

    // Erasing a whole disk, as the service plans it.
    for (const auto& [name, layout] : layouts()) {
        line("erase", name + " uefi", describe(PartitionPlan::eraseDisk(layout, true)));
        line("erase", name + " bios", describe(PartitionPlan::eraseDisk(layout, false)));
    }
    text += '\n';

    // The window's plans, and the service's reading of them on the same disk.
    for (const auto& [name, layoutName, plan] : plans()) {
        line("plan", name + " on " + layoutName, describe(plan.toMap()));
        line("replayed", name, describe(PartitionPlan::fromMap(plan.toMap(), layoutNamed(layoutName))));
    }
    for (const auto& [name, layoutName, map] : tamperedPlans()) {
        line("plan", name + " on " + layoutName, describe(map));
        line("replayed", name, describe(PartitionPlan::fromMap(map, layoutNamed(layoutName))));
    }
    text += '\n';

    // Install's options.
    for (const auto& [name, map] : optionMaps()) {
        line("options", name, describe(map));
        line("parsed", name, describe(optionsFromMap(map)));
    }
    text += '\n';

    // The names the window checks as the person types and the service
    // checks again.
    const std::string longName(32, 'a');
    for (const std::string& name : {std::string("sita"), std::string("_build-2"), std::string(), std::string("Sita"),
                                    std::string("2sita"), std::string("re ion"), longName, longName + 'a',
                                    std::string("a-"), std::string("-a"), std::string("a.b"), std::string("zoë"),
                                    std::string("root"), std::string("x\ty")})
        line("user-name", quote(name), isValidUserName(name) ? "valid" : "invalid");
    const std::string longHost(63, 'a');
    for (const std::string& name : {std::string("sita-pc"), std::string("Laptop2"), std::string("-pc"),
                                    std::string("pc-"), std::string("my.pc"), longHost, longHost + 'a',
                                    std::string("a"), std::string(), std::string("ÄB"), std::string("a_b"),
                                    std::string("A-1")})
        line("host-name", quote(name), isValidHostName(name) ? "valid" : "invalid");
    for (const std::string& name : {std::string("Sita Rai"), std::string("  Ada  "), std::string("Zoë Smith"),
                                    std::string("3D Artist"), std::string(), std::string("ABC123 x"),
                                    std::string("a-b c"), std::string("Ω"), std::string(40, 'Q')})
        line("suggested-user", quote(name), quote(suggestedUserName(name)));
    for (const std::string& name : {std::string("sita"), std::string("_x"), std::string(), std::string("--a"),
                                    std::string(70, 'b'), std::string("zoë"), std::string("a.b"), std::string("A-b")})
        line("suggested-host", quote(name), quote(suggestedHostName(name)));
    for (const std::string& name : {std::string("city-night.jpg"), std::string(), std::string(".."),
                                    std::string(".hidden.jpg"), std::string("../../etc/shadow"), std::string("a/b.jpg"),
                                    std::string(255, 'p'), std::string(256, 'p'), std::string("ü.png")})
        line("picture-name", quote(name), isValidPictureName(name) ? "valid" : "invalid");
    for (const std::string& zone : {std::string("Europe/Berlin"), std::string("America/Argentina/Cordoba"),
                                    std::string("Etc/UTC"), std::string("Etc/GMT+5"), std::string("UTC"),
                                    std::string("../../etc/passwd"), std::string("Europe/../Europe/Berlin"),
                                    std::string("Europe/Nowhere"), std::string("Europe//Berlin"),
                                    std::string("/Europe/Berlin"), std::string("Europe/Berlin "), std::string("Europe")})
        line("time-zone", quote(zone), isValidTimeZone(zone) ? "valid" : "invalid");

    const std::string supported = "de_DE.UTF-8 UTF-8\nde_DE ISO-8859-1\n  zh_TW.UTF-8\tUTF-8  \nsr_RS@latin UTF-8\n"
                                  "# en_US.UTF-8 UTF-8\nja_JP.UTF-8 UTF-8 extra\n";
    line("supported-locales", "file", quote(supported));
    const std::string file = std::filesystem::temp_directory_path() / ("installer-contract-" + std::to_string(::getpid()));
    write(file, supported);
    for (const std::string& locale : {std::string("de_DE.UTF-8"), std::string("zh_TW.UTF-8"),
                                      std::string("sr_RS@latin"), std::string("de_DE"), std::string("fr_FR.UTF-8"),
                                      std::string(), std::string("de_DE.UTF-8 UTF-8"), std::string("en_US.UTF-8"),
                                      std::string("ja_JP.UTF-8")})
        line("locale", quote(locale), isValidLocale(locale, file) ? "valid" : "invalid");
    std::filesystem::remove(file);
    text += '\n';

    // The window reads the service's answers and signals as these types.
    dbus::VariantMap disk {{"path", dbus::Variant(std::string("/dev/loop7"))},
                           {"model", dbus::Variant(std::string("Test disk"))},
                           {"size", dbus::Variant(uint64_t(13'000'000'000))},
                           {"removable", dbus::Variant(false)}};
    line("reply", "GetDisks", describe(dbus::Variant(std::vector<dbus::VariantMap> {disk})));
    line("reply", "GetFileSystems", describe(dbus::Variant(fileSystems())));
    line("signal", "Progress", describe(dbus::Variant(std::tuple<std::string, double>(kStageCopy, 0.04 + 0.66 * 0.5))));
    line("signal", "Finished",
         describe(dbus::Variant(std::tuple<bool, std::string>(false, "The disk is too small"))));
    line("property", "Running", describe(dbus::Variant(true)));
    return text;
}

TEST(Contract, matchesTheFile)
{
    const std::string expected = contract();
    if (const char* write = std::getenv("DANPHE_INSTALLER_WRITE_CONTRACT"); write && *write == '1')
        ASSERT_TRUE(danphe::base::file::writeAtomically(CONTRACT_FILE, expected));
    const std::optional<std::string> file = danphe::base::file::read(CONTRACT_FILE);
    ASSERT_TRUE(file) << CONTRACT_FILE;
    EXPECT_EQ(*file, expected);
}
