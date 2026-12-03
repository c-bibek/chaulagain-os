// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "sharestate.h"

#include <gtest/gtest.h>

using namespace share;

TEST(ShareState, ReadsTheServicesAnswer)
{
    const std::optional<State> state = parseState(R"({
        "deviceName": "Danphe laptop", "mode": "everyone", "visible": true, "visibleUntil": 0, "now": 1700000000,
        "transfers": [
            {"id": "2", "direction": "in", "peer": "Pixel", "what": "“a.jpg”", "kind": "files", "count": 1,
             "state": "transferring", "pin": "1234", "totalBytes": 200, "doneBytes": 50, "paths": [],
             "url": null, "text": null, "updated": 1699999999},
            {"id": "1", "direction": "out", "peer": "Studio", "what": "“b.pdf”", "kind": "files", "count": 1,
             "state": "done", "pin": null, "totalBytes": 10, "doneBytes": 10, "paths": ["/tmp/b.pdf"],
             "url": null, "text": null, "updated": 1699990000}
        ],
        "devices": [{"id": "x", "name": "Pixel", "kind": "phone", "via": "bluetooth"}],
        "discovering": true,
        "settings": {"saveFolder": "/home/a/Downloads", "openLinks": false, "copyText": true},
        "restartPending": false
    })");
    ASSERT_TRUE(state);
    EXPECT_EQ(state->deviceName, "Danphe laptop");
    EXPECT_EQ(state->mode, "everyone");
    EXPECT_TRUE(state->visible);
    ASSERT_EQ(state->transfers.size(), 2u);
    EXPECT_EQ(state->transfers[0].pin, "1234");
    EXPECT_TRUE(state->transfers[0].active());
    EXPECT_DOUBLE_EQ(state->transfers[0].progress(), 0.25);
    EXPECT_EQ(state->transfers[1].paths, std::vector<std::string>{"/tmp/b.pdf"});
    EXPECT_TRUE(state->transfers[1].pin.empty());
    EXPECT_DOUBLE_EQ(state->transfers[1].progress(), 1);
    ASSERT_EQ(state->devices.size(), 1u);
    EXPECT_EQ(state->devices[0].kind, "phone");
    EXPECT_FALSE(state->openLinks);
    EXPECT_EQ(state->saveFolder, "/home/a/Downloads");
    EXPECT_EQ(state->transfersIn("out").size(), 1u);
    EXPECT_EQ(state->latestWith("Studio", "out"), &state->transfers[1]);
    EXPECT_EQ(state->latestWith("Studio", "in"), nullptr);
}

TEST(ShareState, ReadsTheQrPage)
{
    const std::optional<State> state = parseState(R"({
        "transfers": [], "now": 100,
        "web": {"url": "http://10.0.0.2:47128/k/", "qr": ["101", "010", "101"], "until": 700,
                "offered": [{"id": "a", "name": "x.pdf", "size": 12}], "received": [{"name": "y.jpg", "size": 5}]},
        "webError": null
    })");
    ASSERT_TRUE(state);
    EXPECT_TRUE(state->web.active);
    EXPECT_EQ(state->web.url, "http://10.0.0.2:47128/k/");
    EXPECT_EQ(state->web.qr.size(), 3u);
    EXPECT_EQ(state->web.until, 700u);
    ASSERT_EQ(state->web.offered.size(), 1u);
    EXPECT_EQ(state->web.offered[0].name, "x.pdf");
    ASSERT_EQ(state->web.received.size(), 1u);
    EXPECT_EQ(state->web.received[0].size, 5u);
    EXPECT_TRUE(state->webError.empty());

    const std::optional<State> off = parseState(R"({"transfers": [], "web": null, "webError": "No network."})");
    ASSERT_TRUE(off);
    EXPECT_FALSE(off->web.active);
    EXPECT_EQ(off->webError, "No network.");
}

TEST(ShareState, RefusesWhatIsntTheState)
{
    EXPECT_FALSE(parseState(""));
    EXPECT_FALSE(parseState("[]"));
    EXPECT_FALSE(parseState(R"({"deviceName": "x"})"));
}

TEST(ShareState, SkipsMalformedEntries)
{
    const std::optional<State> state =
            parseState(R"({"transfers": [42, {"peer": "no id"}, {"id": "1"}], "devices": [null, {"id": "d"}]})");
    ASSERT_TRUE(state);
    EXPECT_EQ(state->transfers.size(), 1u);
    EXPECT_EQ(state->devices.size(), 1u);
    EXPECT_EQ(state->devices[0].kind, "unknown");
}

TEST(ShareState, WritesSizesAndTimes)
{
    EXPECT_EQ(sizeText(512), "512 bytes");
    EXPECT_EQ(sizeText(340000), "340 KB");
    EXPECT_EQ(sizeText(18100000), "18.1 MB");
    EXPECT_EQ(sizeText(2500000000ull), "2.5 GB");
    EXPECT_EQ(minutesText(492), "8:12");
    EXPECT_EQ(minutesText(5), "0:05");
}
