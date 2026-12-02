// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "cameras.h"

#include <algorithm>
#include <cerrno>
#include <cstdlib>
#include <cstring>
#include <string_view>
#include <ctime>
#include <dirent.h>
#include <fcntl.h>
#include <linux/videodev2.h>
#include <poll.h>
#include <sys/eventfd.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>
#include <utility>

namespace camera {

int64_t monotonicMicroseconds()
{
    timespec now{};
    clock_gettime(CLOCK_MONOTONIC, &now);
    return int64_t(now.tv_sec) * 1000000 + now.tv_nsec / 1000;
}

// ioctl, again when a signal interrupts it.
static int control(int fd, unsigned long request, void* argument)
{
    int result;
    do {
        result = ioctl(fd, request, argument);
    } while (result < 0 && errno == EINTR);
    return result;
}

static CameraError errorFor(int error)
{
    switch (error) {
    case EBUSY:
        return CameraError::Busy;
    case EACCES:
    case EPERM:
        return CameraError::PermissionDenied;
    case ENOENT:
    case ENODEV:
    case ENXIO:
        return CameraError::Disconnected;
    default:
        return CameraError::Failed;
    }
}

static std::string text(const uint8_t* bytes, size_t size)
{
    const char* chars = reinterpret_cast<const char*>(bytes);
    return std::string(chars, strnlen(chars, size));
}

// The frame rates the camera offers for a format and size.
static void addIntervals(int fd, uint32_t pixelFormat, uint32_t width, uint32_t height,
                         std::vector<StreamFormat>& formats)
{
    v4l2_frmivalenum interval{};
    interval.pixel_format = pixelFormat;
    interval.width = width;
    interval.height = height;
    StreamFormat format{pixelFormat, int(width), int(height), 1, 30};
    bool any = false;
    for (interval.index = 0; control(fd, VIDIOC_ENUM_FRAMEINTERVALS, &interval) == 0; ++interval.index) {
        any = true;
        if (interval.type == V4L2_FRMIVAL_TYPE_DISCRETE) {
            format.intervalNumerator = interval.discrete.numerator;
            format.intervalDenominator = interval.discrete.denominator;
            formats.push_back(format);
            continue;
        }
        // A range: its fast end, and 30 a second when the range holds it.
        const v4l2_fract fastest = interval.stepwise.min;
        const v4l2_fract slowest = interval.stepwise.max;
        format.intervalNumerator = fastest.numerator;
        format.intervalDenominator = fastest.denominator;
        formats.push_back(format);
        if (uint64_t(fastest.numerator) * 30 <= fastest.denominator
            && uint64_t(slowest.numerator) * 30 >= slowest.denominator) {
            format.intervalNumerator = 1;
            format.intervalDenominator = 30;
            formats.push_back(format);
        }
        break;
    }
    // A driver that lists no rates streams at its own.
    if (!any)
        formats.push_back(format);
}

static std::vector<StreamFormat> streamFormats(int fd)
{
    static constexpr std::pair<uint32_t, uint32_t> kCommonSizes[] = {{1280, 720}, {640, 480}};
    std::vector<StreamFormat> formats;
    v4l2_fmtdesc description{};
    description.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    for (description.index = 0; control(fd, VIDIOC_ENUM_FMT, &description) == 0; ++description.index) {
        const uint32_t pixelFormat = description.pixelformat;
        if (!isSupported(pixelFormat))
            continue;
        v4l2_frmsizeenum size{};
        size.pixel_format = pixelFormat;
        for (size.index = 0; control(fd, VIDIOC_ENUM_FRAMESIZES, &size) == 0; ++size.index) {
            if (size.type == V4L2_FRMSIZE_TYPE_DISCRETE) {
                addIntervals(fd, pixelFormat, size.discrete.width, size.discrete.height, formats);
                continue;
            }
            // A range of sizes: its largest, and the common ones inside it.
            const v4l2_frmsize_stepwise range = size.stepwise;
            addIntervals(fd, pixelFormat, range.max_width, range.max_height, formats);
            for (const auto& [width, height] : kCommonSizes) {
                const bool inside = width >= range.min_width && width < range.max_width
                        && height >= range.min_height && height < range.max_height
                        && (range.step_width == 0 || (width - range.min_width) % range.step_width == 0)
                        && (range.step_height == 0 || (height - range.min_height) % range.step_height == 0);
                if (inside)
                    addIntervals(fd, pixelFormat, width, height, formats);
            }
            break;
        }
    }
    return formats;
}

std::string displayName(const std::string& cardName)
{
    std::string name = cardName;
    const size_t colon = name.find(": ");
    if (colon != std::string::npos) {
        const std::string first = name.substr(0, colon);
        const std::string second = name.substr(colon + 2);
        if (!second.empty() && first.compare(0, second.size(), second) == 0)
            name = first;
    }
    const size_t start = name.find_first_not_of(' ');
    const size_t end = name.find_last_not_of(' ');
    return start == std::string::npos ? std::string() : name.substr(start, end - start + 1);
}

bool isVideoDeviceName(const std::string& name)
{
    static constexpr std::string_view kPrefix = "video";
    if (name.size() <= kPrefix.size() || name.compare(0, kPrefix.size(), kPrefix) != 0)
        return false;
    return std::all_of(name.begin() + kPrefix.size(), name.end(), [](char c) { return c >= '0' && c <= '9'; });
}

std::optional<CameraInfo> probeCamera(const std::string& path)
{
    const int fd = ::open(path.c_str(), O_RDWR | O_NONBLOCK | O_CLOEXEC);
    if (fd < 0)
        return std::nullopt;
    std::optional<CameraInfo> found;
    v4l2_capability capability{};
    if (control(fd, VIDIOC_QUERYCAP, &capability) == 0) {
        const uint32_t caps = (capability.capabilities & V4L2_CAP_DEVICE_CAPS) ? capability.device_caps
                                                                               : capability.capabilities;
        // A camera's other nodes, such as its metadata, capture no pictures; infrared ones send
        // nothing this app reads.
        if ((caps & V4L2_CAP_VIDEO_CAPTURE) && (caps & V4L2_CAP_STREAMING)) {
            CameraInfo info;
            info.path = path;
            info.name = displayName(text(capability.card, sizeof(capability.card)));
            info.busInfo = text(capability.bus_info, sizeof(capability.bus_info));
            info.formats = streamFormats(fd);
            if (!info.formats.empty())
                found = std::move(info);
        }
    }
    ::close(fd);
    return found;
}

std::vector<CameraInfo> findCameras(const std::string& deviceDirectory)
{
    std::vector<std::pair<long, std::string>> nodes;
    if (DIR* directory = opendir(deviceDirectory.c_str())) {
        while (const dirent* entry = readdir(directory)) {
            const std::string name = entry->d_name;
            if (isVideoDeviceName(name))
                nodes.emplace_back(std::strtol(name.c_str() + 5, nullptr, 10), deviceDirectory + "/" + name);
        }
        closedir(directory);
    }
    std::sort(nodes.begin(), nodes.end());
    std::vector<CameraInfo> cameras;
    for (const auto& [number, path] : nodes) {
        if (std::optional<CameraInfo> info = probeCamera(path))
            cameras.push_back(std::move(*info));
    }
    return cameras;
}

V4l2Source::V4l2Source(std::string path)
    : m_path(std::move(path))
    , m_wakeFd(eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC))
{
}

V4l2Source::~V4l2Source()
{
    stop();
    if (m_wakeFd >= 0)
        ::close(m_wakeFd);
}

CameraError V4l2Source::start(StreamFormat& format, std::string& detail)
{
    stop();
    m_fd = ::open(m_path.c_str(), O_RDWR | O_NONBLOCK | O_CLOEXEC);
    if (m_fd < 0) {
        const int error = errno;
        detail = std::strerror(error);
        return errorFor(error);
    }
    const auto fail = [this, &detail](CameraError kind, int error) {
        detail = std::strerror(error);
        stop();
        return kind;
    };

    const std::optional<StreamFormat> chosen = chooseFormat(streamFormats(m_fd));
    if (!chosen) {
        stop();
        return CameraError::Unsupported;
    }
    v4l2_format request{};
    request.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    request.fmt.pix.width = uint32_t(chosen->width);
    request.fmt.pix.height = uint32_t(chosen->height);
    request.fmt.pix.pixelformat = chosen->pixelFormat;
    request.fmt.pix.field = V4L2_FIELD_ANY;
    if (control(m_fd, VIDIOC_S_FMT, &request) < 0) {
        const int error = errno;
        return fail(errorFor(error), error);
    }
    if (!isSupported(request.fmt.pix.pixelformat) || request.fmt.pix.width == 0 || request.fmt.pix.height == 0) {
        stop();
        return CameraError::Unsupported;
    }
    m_format = *chosen;
    m_format.pixelFormat = request.fmt.pix.pixelformat;
    m_format.width = int(request.fmt.pix.width);
    m_format.height = int(request.fmt.pix.height);
    m_stride = int(request.fmt.pix.bytesperline);
    if (m_stride <= 0)
        m_stride = m_format.pixelFormat == kYuyv ? m_format.width * 2 : m_format.width;

    v4l2_streamparm parameters{};
    parameters.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    parameters.parm.capture.timeperframe.numerator = chosen->intervalNumerator;
    parameters.parm.capture.timeperframe.denominator = chosen->intervalDenominator;
    if (control(m_fd, VIDIOC_S_PARM, &parameters) == 0 && parameters.parm.capture.timeperframe.numerator
        && parameters.parm.capture.timeperframe.denominator) {
        m_format.intervalNumerator = parameters.parm.capture.timeperframe.numerator;
        m_format.intervalDenominator = parameters.parm.capture.timeperframe.denominator;
    }

    v4l2_requestbuffers buffers{};
    buffers.count = 4;
    buffers.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    buffers.memory = V4L2_MEMORY_MMAP;
    if (control(m_fd, VIDIOC_REQBUFS, &buffers) < 0) {
        const int error = errno;
        return fail(errorFor(error), error);
    }
    if (buffers.count < 2) {
        stop();
        detail = "the camera gave too few buffers";
        return CameraError::Failed;
    }
    for (uint32_t index = 0; index < buffers.count; ++index) {
        v4l2_buffer buffer{};
        buffer.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        buffer.memory = V4L2_MEMORY_MMAP;
        buffer.index = index;
        if (control(m_fd, VIDIOC_QUERYBUF, &buffer) < 0) {
            const int error = errno;
            return fail(errorFor(error), error);
        }
        void* start = mmap(nullptr, buffer.length, PROT_READ, MAP_SHARED, m_fd, buffer.m.offset);
        if (start == MAP_FAILED) {
            const int error = errno;
            return fail(CameraError::Failed, error);
        }
        m_buffers.push_back({start, buffer.length});
        if (control(m_fd, VIDIOC_QBUF, &buffer) < 0) {
            const int error = errno;
            return fail(errorFor(error), error);
        }
    }
    v4l2_buf_type type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    if (control(m_fd, VIDIOC_STREAMON, &type) < 0) {
        const int error = errno;
        return fail(errorFor(error), error);
    }
    m_streaming = true;
    format = m_format;
    return CameraError::None;
}

FrameSource::Wait V4l2Source::next(RawFrame& frame, int timeoutMs, CameraError& error)
{
    if (!m_streaming) {
        error = CameraError::Failed;
        return Wait::Failed;
    }
    pollfd fds[2] = {{m_fd, POLLIN, 0}, {m_wakeFd, POLLIN, 0}};
    const int ready = poll(fds, m_wakeFd >= 0 ? 2 : 1, timeoutMs);
    if (ready < 0) {
        if (errno == EINTR)
            return Wait::Timeout;
        error = CameraError::Failed;
        return Wait::Failed;
    }
    if (ready == 0)
        return Wait::Timeout;
    if (m_wakeFd >= 0 && (fds[1].revents & POLLIN)) {
        uint64_t count = 0;
        while (::read(m_wakeFd, &count, sizeof(count)) > 0) {
        }
        return Wait::Woken;
    }
    v4l2_buffer buffer{};
    buffer.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    buffer.memory = V4L2_MEMORY_MMAP;
    if (control(m_fd, VIDIOC_DQBUF, &buffer) < 0) {
        const int code = errno;
        const bool hungUp = fds[0].revents & (POLLERR | POLLHUP | POLLNVAL);
        if (code == EAGAIN && !hungUp)
            return Wait::Timeout;
        error = code == EAGAIN || code == ENODEV ? CameraError::Disconnected : errorFor(code);
        return Wait::Failed;
    }
    if (buffer.index >= m_buffers.size()) {
        error = CameraError::Failed;
        return Wait::Failed;
    }
    // A damaged or empty frame goes straight back.
    if ((buffer.flags & V4L2_BUF_FLAG_ERROR) || buffer.bytesused == 0) {
        control(m_fd, VIDIOC_QBUF, &buffer);
        return Wait::Timeout;
    }
    m_held = int(buffer.index);
    frame.data = static_cast<const uint8_t*>(m_buffers[buffer.index].start);
    frame.size = std::min<size_t>(buffer.bytesused, m_buffers[buffer.index].length);
    frame.format = m_format;
    frame.stride = m_stride;
    const bool monotonic = (buffer.flags & V4L2_BUF_FLAG_TIMESTAMP_MASK) == V4L2_BUF_FLAG_TIMESTAMP_MONOTONIC;
    frame.timeUs = monotonic ? int64_t(buffer.timestamp.tv_sec) * 1000000 + buffer.timestamp.tv_usec
                             : monotonicMicroseconds();
    return Wait::Frame;
}

void V4l2Source::release()
{
    if (m_held < 0 || m_fd < 0)
        return;
    v4l2_buffer buffer{};
    buffer.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    buffer.memory = V4L2_MEMORY_MMAP;
    buffer.index = uint32_t(m_held);
    control(m_fd, VIDIOC_QBUF, &buffer);
    m_held = -1;
}

void V4l2Source::stop()
{
    if (m_fd >= 0 && m_streaming) {
        v4l2_buf_type type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        control(m_fd, VIDIOC_STREAMOFF, &type);
    }
    m_streaming = false;
    m_held = -1;
    for (const Buffer& buffer : m_buffers)
        munmap(buffer.start, buffer.length);
    m_buffers.clear();
    if (m_fd >= 0) {
        ::close(m_fd);
        m_fd = -1;
    }
}

void V4l2Source::wake()
{
    if (m_wakeFd < 0)
        return;
    const uint64_t one = 1;
    [[maybe_unused]] const ssize_t written = ::write(m_wakeFd, &one, sizeof(one));
}

} // namespace camera
