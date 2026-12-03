// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "shareservice.h"

#include <ctime>
#include <string>
#include <vector>

// A service that records what it's asked and reports the state it's given.
class FakeShareService : public share::ShareService
{
public:
    share::State current;
    bool available = true;
    // Each call as "Method arg…".
    std::vector<std::string> calls;

    const share::State& state() const override { return current; }
    bool isAvailable() const override { return available; }

    void setMode(const std::string& mode) override { record("SetMode " + mode); }
    void showForTenMinutes() override { record("ShowForTenMinutes"); }
    void setDeviceName(const std::string& name) override { record("SetDeviceName " + name); }
    void setSaveFolder(const std::string& folder) override { record("SetSaveFolder " + folder); }
    void setOpenLinks(bool on) override { record(std::string("SetOpenLinks ") + (on ? "true" : "false")); }
    void setCopyText(bool on) override { record(std::string("SetCopyText ") + (on ? "true" : "false")); }
    void accept(const std::string& id) override { record("Accept " + id); }
    void decline(const std::string& id) override { record("Decline " + id); }
    void cancel(const std::string& id) override { record("Cancel " + id); }
    void open(const std::string& id) override { record("Open " + id); }
    void showInFolder(const std::string& id) override { record("ShowInFolder " + id); }
    void copyText(const std::string& id) override { record("CopyText " + id); }
    void clearHistory(const std::string& direction) override { record("ClearHistory " + direction); }
    void startDiscovery() override { record("StartDiscovery"); }
    void stopDiscovery() override { record("StopDiscovery"); }
    void sendFiles(const std::string& device, const std::vector<std::string>& paths) override
    {
        std::string call = "SendFiles " + device;
        for (const std::string& path : paths)
            call += " " + path;
        record(call);
    }

    void startWebShare() override { record("StartWebShare"); }
    void stopWebShare() override { record("StopWebShare"); }
    void offerFiles(const std::vector<std::string>& paths) override
    {
        std::string call = "OfferFiles";
        for (const std::string& path : paths)
            call += " " + path;
        record(call);
    }
    void removeOffered(const std::string& id) override { record("RemoveOffered " + id); }

    // Tells the window the state changed.
    void changed()
    {
        if (onChanged)
            onChanged();
    }

    bool called(const std::string& call) const
    {
        for (const std::string& made : calls) {
            if (made == call)
                return true;
        }
        return false;
    }

    // A believable state: visible for ten minutes, two devices nearby, a question waiting and some
    // history.
    static share::State sample()
    {
        const uint64_t now = uint64_t(std::time(nullptr));
        share::State state;
        state.deviceName = "Danphe laptop";
        state.mode = "ten-minutes";
        state.visible = true;
        state.now = now;
        state.visibleUntil = now + 492;
        state.saveFolder = "/home/someone/Downloads";
        state.devices = {{"p1", "Asha's phone", "phone", "wifi"}, {"t1", "Asha's tablet", "tablet", "bluetooth"},
                         {"c1", "Studio Danphe", "laptop", "wifi"}};
        share::Transfer asking;
        asking.id = "9";
        asking.direction = "in";
        asking.peer = "Asha's phone";
        asking.what = "“IMG_2041.jpg” and 2 more";
        asking.kind = "files";
        asking.count = 3;
        asking.state = "asking";
        asking.pin = "4821";
        asking.totalBytes = 18100000;
        asking.updated = now;
        share::Transfer photos = asking;
        photos.id = "8";
        photos.state = "done";
        photos.pin.clear();
        photos.paths = {"/home/someone/Downloads/IMG_2038.jpg"};
        photos.updated = now - 600;
        share::Transfer link;
        link.id = "7";
        link.direction = "in";
        link.peer = "Asha's phone";
        link.what = "A link";
        link.kind = "link";
        link.state = "done";
        link.url = "https://example.org/";
        link.updated = now - 1300;
        share::Transfer text = link;
        text.id = "6";
        text.kind = "text";
        text.what = "Text";
        text.url.clear();
        text.text = "Meet at the north gate at five";
        text.updated = now - 2400;
        share::Transfer sending;
        sending.id = "10";
        sending.direction = "out";
        sending.peer = "Asha's tablet";
        sending.what = "“notes.pdf”";
        sending.kind = "files";
        sending.count = 1;
        sending.state = "transferring";
        sending.totalBytes = 340000;
        sending.doneBytes = 218000;
        sending.updated = now;
        share::Transfer declined = sending;
        declined.id = "5";
        declined.peer = "Asha's phone";
        declined.what = "“beach.jpg”";
        declined.state = "declined";
        declined.updated = now - 900;
        state.transfers = {sending, asking, photos, declined, link, text};
        state.web.active = true;
        state.web.url = "http://192.168.1.20:47128/0123456789abcdef0123456789abcdef/";
        state.web.until = now + 580;
        state.web.qr = sampleQr();
        state.web.offered = {{"a1", "notes.pdf", 340000}, {"b2", "beach.jpg", 2100000}};
        state.web.received = {{"IMG_2041.jpg", 1800000}};
        return state;
    }

    // A believable QR code: finder squares in three corners, a pattern elsewhere. It encodes
    // nothing.
    static std::vector<std::string> sampleQr()
    {
        const int n = 29;
        std::vector<std::string> rows(n, std::string(n, '0'));
        unsigned seed = 7;
        for (int y = 0; y < n; ++y) {
            for (int x = 0; x < n; ++x) {
                seed = seed * 1103515245u + 12345u;
                rows[y][x] = (seed >> 16) % 2 ? '1' : '0';
            }
        }
        const auto finder = [&](int left, int top) {
            for (int y = 0; y < 7; ++y) {
                for (int x = 0; x < 7; ++x) {
                    const bool ring = x == 0 || y == 0 || x == 6 || y == 6;
                    const bool core = x >= 2 && x <= 4 && y >= 2 && y <= 4;
                    rows[top + y][left + x] = ring || core ? '1' : '0';
                }
            }
            for (int i = -1; i <= 7; ++i) {
                for (const auto& [px, py] : {std::pair{left + i, top - 1}, std::pair{left + i, top + 7},
                                            std::pair{left - 1, top + i}, std::pair{left + 7, top + i}}) {
                    if (px >= 0 && py >= 0 && px < n && py < n)
                        rows[py][px] = '0';
                }
            }
        };
        finder(0, 0);
        finder(n - 7, 0);
        finder(0, n - 7);
        return rows;
    }

private:
    void record(std::string call) { calls.push_back(std::move(call)); }
};
