// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <cstdint>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

namespace share {

// One transfer, as the service reports it: one in progress, or one in the history.
struct Transfer
{
    std::string id;
    // "in" or "out".
    std::string direction;
    // The other device's name.
    std::string peer;
    // What's shared, for people: "“photo.jpg”", "“a.jpg” and 2 more", "A link: …".
    std::string what;
    // files, link, text or wifi.
    std::string kind;
    size_t count = 0;
    // asking, waiting, transferring, done, declined, cancelled or failed.
    std::string state;
    std::string pin;
    uint64_t totalBytes = 0;
    uint64_t doneBytes = 0;
    std::vector<std::string> paths;
    std::string url;
    std::string text;
    // Seconds since 1970 of the last change.
    uint64_t updated = 0;

    bool incoming() const { return direction == "in"; }
    bool active() const { return state == "asking" || state == "waiting" || state == "transferring"; }
    // Between 0 and 1.
    double progress() const;
};

// A device to send to.
struct Device
{
    std::string id;
    std::string name;
    // phone, tablet, laptop or unknown.
    std::string kind;
    // wifi or bluetooth.
    std::string via;
};

// The QR page: a web page phones open from a QR code on this computer.
struct WebShare
{
    struct Offered
    {
        std::string id;
        std::string name;
        uint64_t size = 0;
    };
    struct Received
    {
        std::string name;
        uint64_t size = 0;
    };

    bool active = false;
    std::string url;
    // The QR code, one string of '1' (dark) and '0' per row.
    std::vector<std::string> qr;
    // When it stops by itself unless used, in seconds since 1970.
    uint64_t until = 0;
    std::vector<Offered> offered;
    std::vector<Received> received;
};

struct State
{
    std::string deviceName;
    // everyone, ten-minutes or no-one.
    std::string mode = "ten-minutes";
    // Whether phones can see this computer right now.
    bool visible = false;
    // When the current ten minutes end, in seconds since 1970; 0 otherwise.
    uint64_t visibleUntil = 0;
    // The service's clock when it answered.
    uint64_t now = 0;
    // Newest first.
    std::vector<Transfer> transfers;
    std::vector<Device> devices;
    bool discovering = false;
    std::string saveFolder;
    bool openLinks = true;
    bool copyText = true;
    // A new name or folder takes effect once nothing is moving.
    bool restartPending = false;
    WebShare web;
    // Why the QR page couldn't start, for people.
    std::string webError;

    // The transfers going one way, newest first.
    std::vector<const Transfer*> transfersIn(std::string_view direction) const;
    // The newest transfer to or from a device of this name.
    const Transfer* latestWith(std::string_view peer, std::string_view direction) const;
};

// The service's GetState answer; nothing when it isn't the JSON expected.
std::optional<State> parseState(std::string_view json);

// "340 KB", "18.1 MB", "2 GB".
std::string sizeText(uint64_t bytes);
// "8:12".
std::string minutesText(uint64_t seconds);

} // namespace share
