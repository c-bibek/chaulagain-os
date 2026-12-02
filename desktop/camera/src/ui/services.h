// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "cameras.h"
#include "framesource.h"
#include "privacy.h"

#include <functional>
#include <memory>
#include <string>
#include <vector>

// What the window works with: the computer's, or the tests' stand-ins.
struct CameraServices
{
    // The cameras there are now.
    std::function<std::vector<camera::CameraInfo>()> findCameras;
    // The pictures of one of them.
    std::function<std::unique_ptr<camera::FrameSource>(const camera::CameraInfo&)> openCamera;
    std::shared_ptr<camera::PrivacySwitches> privacy;
    // Whether videos record sound.
    bool sound = true;
    std::string photoFolder;
    std::string videoFolder;
    // Where the window keeps its choices; empty keeps them for this run alone.
    std::string settingsPath;
    // The folder where video devices come and go; empty watches none.
    std::string deviceFolder;
    // Opens a file in the app that shows its type, which takes the activation token.
    std::function<void(const std::string& path, const std::string& mimeType, const std::string& token)> openFile;
    // Shows a file in Files.
    std::function<void(const std::string& path)> showInFiles;

    // The computer's cameras and switches, and the user's folders. A picture file named by
    // DANPHE_CAMERA_DEMO stands in for the cameras, for trying the app and for its store pictures.
    static CameraServices system();
};
