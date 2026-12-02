# Camera

Take photos and videos with your computer's camera on Danphe. The picture fills
the window in its own shape, mirrored like a mirror if you like, and the shutter
takes a photo or starts and stops a video, now or after a 3 or 10 second timer.
Photos go to **Pictures/Camera** and videos, with sound, to **Videos/Camera**;
the last one waits beside the shutter, a click away.

<img src="screenshots/camera.png" alt="Camera" width="1000">

- Photos are JPEG files; videos are MP4 files with H.264 video and AAC sound.
- Space or Return works the shutter, Escape calls off the timer, and Ctrl+1 and
  Ctrl+2 switch between photos and videos.
- With more than one camera, a button beside the timer switches between them,
  and Camera remembers the one you chose.
- Camera follows the system's camera and microphone switches in Control Center.
  When the camera is turned off, Camera says so and offers to turn it on, which
  asks for your password. When the microphone is off, videos are recorded
  without sound, and Camera tells you.
- Plug a camera in or out while Camera is open and it follows. When another app
  is using the camera, Camera waits and takes the picture back when it is free.

## Dependencies

Camera uses danphe-toolkit, FFmpeg's libraries to decode, scale and encode
(libavcodec, libavformat, libavutil, libswscale), and PipeWire for sound;
GoogleTest for the tests.

```sh
sudo apt install cmake pkgconf libavcodec-dev libavformat-dev libavutil-dev \
    libswscale-dev libpipewire-0.3-dev libgtest-dev
```

## Build and install

```sh
mkdir build
cd build
cmake -DCMAKE_INSTALL_PREFIX=/usr ..
make
sudo make install
```

## Trying it without a camera

`DANPHE_CAMERA_DEMO=picture.jpg danphe-camera` shows the picture in place of a
camera, as if a camera were pointed at it.

## Tests

```sh
cmake -DBUILD_TESTING=ON ..
make
ctest --output-on-failure
```

The tests need no camera: a still picture stands in for one.

## License

BSD-3-Clause; see [LICENSE](LICENSE).
