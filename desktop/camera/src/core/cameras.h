// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "framesource.h"

#include <optional>
#include <string>
#include <vector>

namespace camera {

// A video capture device.
struct CameraInfo
{
    // Such as /dev/video0.
    std::string path;
    // As the driver names it, tidied (displayName()).
    std::string name;
    // Where it is plugged in, which stays when its device number changes.
    std::string busInfo;
    std::vector<StreamFormat> formats;

    bool operator==(const CameraInfo&) const = default;
};

// The cameras in the device folder that capture pictures this app reads, by device number.
std::vector<CameraInfo> findCameras(const std::string& deviceDirectory = "/dev");
// The device at the path, if it is such a camera.
std::optional<CameraInfo> probeCamera(const std::string& path);
// The name to show for a driver's card name: USB cameras repeat theirs after a colon, cut short
// ("HP HD Webcam: HP HD We" is "HP HD Webcam").
std::string displayName(const std::string& cardName);
// Whether a device file's name is a video device's, "video" and a number.
bool isVideoDeviceName(const std::string& name);

// Streams from a V4L2 camera through memory-mapped buffers.
class V4l2Source : public FrameSource
{
public:
    explicit V4l2Source(std::string path);
    ~V4l2Source() override;

    V4l2Source(const V4l2Source&) = delete;
    V4l2Source& operator=(const V4l2Source&) = delete;

    CameraError start(StreamFormat& format, std::string& detail) override;
    Wait next(RawFrame& frame, int timeoutMs, CameraError& error) override;
    void release() override;
    void stop() override;
    void wake() override;

private:
    struct Buffer
    {
        void* start = nullptr;
        size_t length = 0;
    };

    std::string m_path;
    int m_fd = -1;
    int m_wakeFd = -1;
    std::vector<Buffer> m_buffers;
    StreamFormat m_format;
    int m_stride = 0;
    int m_held = -1;
    bool m_streaming = false;
};

} // namespace camera
