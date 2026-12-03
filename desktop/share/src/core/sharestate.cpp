// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "sharestate.h"

#include "base/json.h"

#include <algorithm>
#include <cmath>
#include <cstdio>

namespace share {

namespace json = danphe::base::json;

double Transfer::progress() const
{
    if (state == "done")
        return 1;
    if (totalBytes == 0)
        return 0;
    return std::clamp(double(doneBytes) / double(totalBytes), 0.0, 1.0);
}

std::vector<const Transfer*> State::transfersIn(std::string_view direction) const
{
    std::vector<const Transfer*> found;
    for (const Transfer& transfer : transfers) {
        if (transfer.direction == direction)
            found.push_back(&transfer);
    }
    return found;
}

const Transfer* State::latestWith(std::string_view peer, std::string_view direction) const
{
    for (const Transfer& transfer : transfers) {
        if (transfer.peer == peer && transfer.direction == direction)
            return &transfer;
    }
    return nullptr;
}

static uint64_t unsignedOf(const json::Value& value)
{
    const double number = value.toDouble();
    return number > 0 ? uint64_t(number) : 0;
}

static Transfer transferOf(const json::Value& value)
{
    Transfer transfer;
    transfer.id = value["id"].toString();
    transfer.direction = value["direction"].toString();
    transfer.peer = value["peer"].toString();
    transfer.what = value["what"].toString();
    transfer.kind = value["kind"].toString("files");
    transfer.count = size_t(unsignedOf(value["count"]));
    transfer.state = value["state"].toString();
    transfer.pin = value["pin"].toString();
    transfer.totalBytes = unsignedOf(value["totalBytes"]);
    transfer.doneBytes = unsignedOf(value["doneBytes"]);
    if (value["paths"].isArray()) {
        for (const json::Value& path : value["paths"].toArray()) {
            if (path.isString())
                transfer.paths.push_back(path.toString());
        }
    }
    transfer.url = value["url"].toString();
    transfer.text = value["text"].toString();
    transfer.updated = unsignedOf(value["updated"]);
    return transfer;
}

std::optional<State> parseState(std::string_view text)
{
    const std::optional<json::Value> parsed = json::Value::parse(text);
    if (!parsed || !parsed->isObject() || !(*parsed)["transfers"].isArray())
        return std::nullopt;
    const json::Value& root = *parsed;
    State state;
    state.deviceName = root["deviceName"].toString();
    state.mode = root["mode"].toString("ten-minutes");
    state.visible = root["visible"].toBool();
    state.visibleUntil = unsignedOf(root["visibleUntil"]);
    state.now = unsignedOf(root["now"]);
    state.discovering = root["discovering"].toBool();
    state.restartPending = root["restartPending"].toBool();
    for (const json::Value& transfer : root["transfers"].toArray()) {
        if (transfer.isObject() && transfer["id"].isString())
            state.transfers.push_back(transferOf(transfer));
    }
    if (root["devices"].isArray()) {
        for (const json::Value& device : root["devices"].toArray()) {
            if (!device.isObject() || !device["id"].isString())
                continue;
            state.devices.push_back({device["id"].toString(), device["name"].toString(),
                                     device["kind"].toString("unknown"), device["via"].toString()});
        }
    }
    const json::Value& web = root["web"];
    if (web.isObject()) {
        state.web.active = true;
        state.web.url = web["url"].toString();
        state.web.until = unsignedOf(web["until"]);
        if (web["qr"].isArray()) {
            for (const json::Value& row : web["qr"].toArray()) {
                if (row.isString())
                    state.web.qr.push_back(row.toString());
            }
        }
        if (web["offered"].isArray()) {
            for (const json::Value& item : web["offered"].toArray()) {
                if (item.isObject() && item["id"].isString())
                    state.web.offered.push_back({item["id"].toString(), item["name"].toString(), unsignedOf(item["size"])});
            }
        }
        if (web["received"].isArray()) {
            for (const json::Value& item : web["received"].toArray()) {
                if (item.isObject())
                    state.web.received.push_back({item["name"].toString(), unsignedOf(item["size"])});
            }
        }
    }
    state.webError = root["webError"].toString();
    const json::Value& settings = root["settings"];
    if (settings.isObject()) {
        state.saveFolder = settings["saveFolder"].toString();
        state.openLinks = settings["openLinks"].toBool(true);
        state.copyText = settings["copyText"].toBool(true);
    }
    return state;
}

std::string sizeText(uint64_t bytes)
{
    char text[32];
    if (bytes < 1000)
        std::snprintf(text, sizeof text, "%llu bytes", static_cast<unsigned long long>(bytes));
    else if (bytes < 1000 * 1000)
        std::snprintf(text, sizeof text, "%.0f KB", std::round(double(bytes) / 1000));
    else if (bytes < 1000ull * 1000 * 1000)
        std::snprintf(text, sizeof text, "%.1f MB", double(bytes) / 1e6);
    else
        std::snprintf(text, sizeof text, "%.1f GB", double(bytes) / 1e9);
    return text;
}

std::string minutesText(uint64_t seconds)
{
    char text[32];
    std::snprintf(text, sizeof text, "%llu:%02llu", static_cast<unsigned long long>(seconds / 60),
                  static_cast<unsigned long long>(seconds % 60));
    return text;
}

} // namespace share
