find_package(GTest)
if(NOT GTest_FOUND)
    message(FATAL_ERROR "BUILD_TESTING=ON needs GoogleTest (Debian: libgtest-dev)")
endif()
pkg_check_modules(WaylandClient REQUIRED IMPORTED_TARGET wayland-client)

add_library(danphe-test-loop STATIC loop_test_util.cpp)
target_link_libraries(danphe-test-loop PUBLIC danphe-core)

# danphe_add_test(name libraries...)
function(danphe_add_test name)
    add_executable(${name} ${name}.cpp gtest_toolkit_main.cpp)
    target_include_directories(${name} PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
    target_link_libraries(${name} PRIVATE GTest::gtest danphe-core danphe-test-loop
        ${ARGN})
    add_test(NAME ${name} COMMAND ${name})
endfunction()

danphe_add_test(main_loop_test danphe-toolkit-host)
danphe_add_test(core_test)
target_sources(core_test PRIVATE ${PROJECT_SOURCE_DIR}/src/core/compositor_options.cpp)
target_compile_definitions(core_test PRIVATE
    DANPHE_PORTAL_BACKEND="${CMAKE_INSTALL_FULL_LIBEXECDIR}/xdg-desktop-portal-danphe"
    DANPHE_SCREEN_RECORDER="${CMAKE_INSTALL_FULL_LIBEXECDIR}/danphe-screenrecorder"
    DANPHE_BINDIR="${CMAKE_INSTALL_FULL_BINDIR}")

danphe_add_test(image_capture_test danphe-compositor-core danphe-session PkgConfig::WaylandClient)
danphe_add_test(serial_tracker_test danphe-wayland)
danphe_add_test(client_tracker_test danphe-wayland)
danphe_add_test(wayland_server_test danphe-wayland PkgConfig::WaylandClient)
danphe_add_test(scene_test danphe-scene)
danphe_add_test(shm_pool_test danphe-compositor-core)
danphe_add_test(buffer_test danphe-compositor-core)
danphe_add_test(surface_test danphe-compositor-core)
danphe_add_test(wayland_protocol_test danphe-compositor-core danphe-wayland-dmabuf
    PkgConfig::WaylandClient)
danphe_add_test(xkb_tracker_test danphe-input)
danphe_add_test(key_translator_test danphe-input)
danphe_add_test(input_test danphe-input)
danphe_add_test(vt_switch_test danphe-input)
danphe_add_test(computer_control_test danphe-computer-control)
danphe_add_test(remembered_apps_test danphe-computer-control)
danphe_add_test(touch_test danphe-input)
foreach(test pointer_acceleration_test touchpad_click_test)
    add_executable(${test} ${test}.cpp)
    target_link_libraries(${test} PRIVATE danphe-mouse-settings GTest::gtest_main)
    add_test(NAME ${test} COMMAND ${test})
endforeach()
add_executable(mouse_settings_test mouse_settings_test.cpp)
target_include_directories(mouse_settings_test PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
target_link_libraries(mouse_settings_test PRIVATE danphe-mouse-settings GTest::gtest_main)
add_test(NAME mouse_settings_test COMMAND mouse_settings_test)
add_executable(touchpad_settings_test touchpad_settings_test.cpp)
target_include_directories(touchpad_settings_test PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
target_link_libraries(touchpad_settings_test PRIVATE danphe-mouse-settings GTest::gtest_main)
add_test(NAME touchpad_settings_test COMMAND touchpad_settings_test)
add_executable(touchscreen_settings_test touchscreen_settings_test.cpp)
target_include_directories(touchscreen_settings_test PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
target_link_libraries(touchscreen_settings_test PRIVATE danphe-mouse-settings GTest::gtest_main)
add_test(NAME touchscreen_settings_test COMMAND touchscreen_settings_test)
add_executable(keyboard_settings_test keyboard_settings_test.cpp)
target_include_directories(keyboard_settings_test PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
target_link_libraries(keyboard_settings_test PRIVATE danphe-keyboard-settings GTest::gtest_main)
add_test(NAME keyboard_settings_test COMMAND keyboard_settings_test)
danphe_add_test(drm_selection_test danphe-backend)
danphe_add_test(drm_properties_test danphe-backend)
danphe_add_test(drm_configuration_planner_test danphe-fake-drm)
danphe_add_test(drm_multi_device_planner_test danphe-backend)
danphe_add_test(drm_hotplug_monitor_test danphe-backend)
danphe_add_test(gpu_boost_policy_test danphe-backend)
danphe_add_test(libseat_session_test danphe-backend)

add_executable(danphe-shm-demo manual/shm_client.cpp)
target_link_libraries(danphe-shm-demo PRIVATE PkgConfig::WaylandClient)

danphe_add_test(sub_surface_test danphe-compositor-core)
danphe_add_test(wm_test danphe-wm)
danphe_add_test(subsurface_output_protocol_test danphe-compositor-core PkgConfig::WaylandClient)
danphe_add_test(seat_protocol_test danphe-wayland-input danphe-wm
    PkgConfig::WaylandClient PkgConfig::Xkbcommon)
danphe_add_test(xdg_positioner_test danphe-wayland-shell)
danphe_add_test(shell_surface_test danphe-decoration)
danphe_add_test(shell_surface_crossfade_test danphe-decoration)
danphe_add_test(shell_surface_multi_display_test danphe-decoration)
danphe_add_test(shell_surface_popup_test danphe-decoration)
danphe_add_test(shell_surface_shadow_test danphe-decoration)
danphe_add_test(decoration_test danphe-decoration)
danphe_add_test(text_test danphe-decoration PkgConfig::TitleText)
danphe_add_test(xdg_shell_protocol_test danphe-wayland-shell danphe-wayland-input
    danphe-wayland-private-shell PkgConfig::WaylandClient)
danphe_add_test(status_item_protocol_test danphe-wayland-shell danphe-wayland-input
    PkgConfig::WaylandClient)
danphe_add_test(main_menu_protocol_test danphe-wayland-shell danphe-wayland-input
    PkgConfig::WaylandClient)
danphe_add_test(gtk_shell_protocol_test danphe-wayland-shell PkgConfig::WaylandClient)
danphe_add_test(protocol_binding_test danphe-wayland-globals PkgConfig::WaylandClient)
set_tests_properties(protocol_binding_test PROPERTIES TIMEOUT 60)
# DANPHE_LIBFUZZER needs clang.
option(DANPHE_LIBFUZZER "Build protocol_fuzzer for libFuzzer" OFF)
add_executable(protocol_fuzzer protocol_fuzzer.cpp)
target_include_directories(protocol_fuzzer PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
target_link_libraries(protocol_fuzzer PRIVATE danphe-wayland-globals PkgConfig::WaylandClient)
if(DANPHE_LIBFUZZER)
    target_compile_definitions(protocol_fuzzer PRIVATE DANPHE_LIBFUZZER)
    target_compile_options(protocol_fuzzer PRIVATE -fsanitize=fuzzer,address)
    target_link_options(protocol_fuzzer PRIVATE -fsanitize=fuzzer,address)
else()
    add_test(NAME protocol_fuzzer COMMAND protocol_fuzzer)
    set_tests_properties(protocol_fuzzer PROPERTIES TIMEOUT 300)
endif()
danphe_add_test(xdg_foreign_protocol_test danphe-wayland-shell danphe-wayland-input
    PkgConfig::WaylandClient)
danphe_add_test(xdg_toplevel_drag_protocol_test danphe-wayland-shell danphe-wayland-input
    PkgConfig::WaylandClient)
danphe_add_test(foreign_toplevel_list_test danphe-wayland-private-shell danphe-input
    danphe-compositor-core PkgConfig::WaylandClient)
danphe_add_test(private_shell_protocol_test danphe-wayland-private-shell
    danphe-wayland-shell danphe-wayland-input PkgConfig::WaylandClient)
danphe_add_test(work_area_test danphe-wm)
danphe_add_test(dock_layout_test danphe-wm)
danphe_add_test(session_lock_test danphe-session danphe-wm danphe-scene danphe-decoration)
danphe_add_test(accelerator_test danphe-accelerators danphe-session danphe-wm
    danphe-scene)
danphe_add_test(xdg_decoration_protocol_test danphe-wayland-shell danphe-wayland-input
    danphe-decoration PkgConfig::WaylandClient)
add_executable(danphe-subsurface-demo manual/subsurface_client.cpp)
target_link_libraries(danphe-subsurface-demo PRIVATE PkgConfig::WaylandClient)

add_executable(danphe-xdg-demo manual/xdg_client.cpp)
target_link_libraries(danphe-xdg-demo PRIVATE PkgConfig::WaylandClient danphe-protocols)

add_executable(danphe-decoration-demo manual/decoration_client.cpp)
target_link_libraries(danphe-decoration-demo
    PRIVATE PkgConfig::WaylandClient danphe-protocols)

add_executable(danphe-shell-session-launcher manual/shell_session_launcher.cpp)

add_executable(danphe-input-demo manual/input_client.cpp)
target_link_libraries(danphe-input-demo PRIVATE PkgConfig::WaylandClient PkgConfig::Xkbcommon)
target_compile_definitions(subsurface_output_protocol_test PRIVATE
    SUBSURFACE_DEMO_PATH="$<TARGET_FILE:danphe-subsurface-demo>")
add_dependencies(subsurface_output_protocol_test danphe-subsurface-demo)

danphe_add_test(output_scheduler_test danphe-output-scheduler danphe-compositor-core danphe-decoration)

danphe_add_test(clipboard_protocol_test danphe-wayland-input PkgConfig::WaylandClient)
set_tests_properties(clipboard_protocol_test PROPERTIES TIMEOUT 30)

danphe_add_test(selection_test danphe-input)

danphe_add_test(dmabuf_test danphe-wayland-dmabuf danphe-compositor-core
    PkgConfig::WaylandClient PkgConfig::Libdrm)

danphe_add_test(shadow_test danphe-decoration)
danphe_add_test(shadow_controller_test danphe-decoration)
danphe_add_test(shadow_pixel_test danphe-decoration danphe-render)
set_tests_properties(shadow_pixel_test PROPERTIES ENVIRONMENT "LIBGL_ALWAYS_SOFTWARE=1;EGL_PLATFORM=surfaceless")

danphe_add_test(motion_test danphe-scene)
danphe_add_test(window_animation_test danphe-scene)
danphe_add_test(screen_transition_node_test danphe-scene)
danphe_add_test(desk_switch_node_test danphe-scene)
danphe_add_test(desks_test danphe-wm)
danphe_add_test(overview_layout_test danphe-wm)
danphe_add_test(overview_node_test danphe-scene)
danphe_add_test(overview_test danphe-wm)
danphe_add_test(show_desktop_test danphe-wm)
danphe_add_test(hot_corner_test danphe-accelerators)
danphe_add_test(menu_shortcut_test danphe-accelerators)

danphe_add_test(cursor_test danphe-cursor)
danphe_add_test(output_cursor_router_test danphe-cursor)

danphe_add_test(overlay_candidate_test danphe-scene)
danphe_add_test(plane_assignment_test danphe-backend PkgConfig::Libdrm)
danphe_add_test(sync_fence_test danphe-sync danphe-compositor-core)
danphe_add_test(commit_readiness_test danphe-sync danphe-compositor-core)

add_library(danphe-fake-drm STATIC fake_drm_device.cpp fake_drm_device.h)
target_include_directories(danphe-fake-drm PUBLIC ${CMAKE_CURRENT_SOURCE_DIR})
target_link_libraries(danphe-fake-drm PUBLIC danphe-backend PkgConfig::Libdrm)

danphe_add_test(scanout_test danphe-fake-drm danphe-compositor-core)
danphe_add_test(hardware_cursor_test danphe-fake-drm danphe-cursor danphe-session)

danphe_add_test(window_hints_protocol_test danphe-wayland-shell PkgConfig::WaylandClient)
danphe_add_test(surface_blur_protocol_test danphe-wayland-shell PkgConfig::WaylandClient)

danphe_add_test(dnd_protocol_test danphe-cursor danphe-wayland-input
    danphe-wayland-private-shell PkgConfig::WaylandClient)

danphe_add_test(data_control_protocol_test danphe-wayland-input danphe-wayland-private-shell
    danphe-wayland-shell PkgConfig::WaylandClient)

danphe_add_test(dnd_toolkit_test danphe-wayland-input danphe-wayland-shell PkgConfig::WaylandClient)
target_compile_definitions(dnd_toolkit_test PRIVATE GTK_DND_CLIENT="${CMAKE_CURRENT_SOURCE_DIR}/dnd/gtk_client.py")
set_tests_properties(dnd_toolkit_test PROPERTIES TIMEOUT 70)

set_tests_properties(private_shell_protocol_test PROPERTIES TIMEOUT 60)

danphe_add_test(viewporter_test danphe-compositor-core)
danphe_add_test(viewporter_protocol_test danphe-compositor-core PkgConfig::WaylandClient)
set_tests_properties(viewporter_protocol_test PROPERTIES TIMEOUT 30)
danphe_add_test(viewporter_pixel_test danphe-compositor-core danphe-input danphe-render
    PkgConfig::Gbm PkgConfig::Libdrm)
set_tests_properties(viewporter_pixel_test PROPERTIES ENVIRONMENT "LIBGL_ALWAYS_SOFTWARE=1;EGL_PLATFORM=surfaceless")

danphe_add_test(fractional_scale_protocol_test danphe-compositor-core PkgConfig::WaylandClient)
set_tests_properties(fractional_scale_protocol_test PROPERTIES TIMEOUT 30)

danphe_add_test(fractional_scale_pixel_test danphe-compositor-core danphe-render)
set_tests_properties(fractional_scale_pixel_test PROPERTIES ENVIRONMENT "LIBGL_ALWAYS_SOFTWARE=1;EGL_PLATFORM=surfaceless")

danphe_add_test(output_scale_test danphe-input)
danphe_add_test(display_types_test danphe-display)
danphe_add_test(edid_test danphe-display)
danphe_add_test(display_preferences_test danphe-display)
danphe_add_test(recommended_scale_test danphe-display)
danphe_add_test(display_transform_test danphe-display)
danphe_add_test(mirror_transform_test danphe-display)
danphe_add_test(display_layout_test danphe-display)
danphe_add_test(chromeos_display_layout_test danphe-display)
danphe_add_test(display_configuration_validator_test danphe-display)
danphe_add_test(display_manager_test danphe-display)
danphe_add_test(native_display_delegate_test danphe-display)
target_sources(native_display_delegate_test PRIVATE
    fake_native_display_delegate.cpp fake_native_display_delegate.h)
danphe_add_test(display_configuration_controller_test danphe-display)
target_sources(display_configuration_controller_test PRIVATE
    fake_native_display_delegate.cpp fake_native_display_delegate.h)
danphe_add_test(night_light_test danphe-display)
danphe_add_test(display_config_service_test danphe-display-ipc)
target_sources(display_config_service_test PRIVATE
    fake_native_display_delegate.cpp fake_native_display_delegate.h)

danphe_add_test(presentation_test danphe-compositor-core)
danphe_add_test(presentation_protocol_test danphe-compositor-core PkgConfig::WaylandClient)
add_executable(danphe-presentation-client manual/presentation_client.cpp)
target_link_libraries(danphe-presentation-client PRIVATE danphe-protocols PkgConfig::WaylandClient)

danphe_add_test(drm_output_test danphe-backend danphe-compositor-core PkgConfig::WaylandClient)
target_sources(drm_output_test PRIVATE fake_drm_device.cpp)
set_tests_properties(drm_output_test PROPERTIES TIMEOUT 60 ENVIRONMENT "LIBGL_ALWAYS_SOFTWARE=1;EGL_PLATFORM=surfaceless")

danphe_add_test(window_visual_test danphe-decoration)
danphe_add_test(window_visual_pixel_test danphe-decoration danphe-render)
set_tests_properties(window_visual_pixel_test PROPERTIES ENVIRONMENT "LIBGL_ALWAYS_SOFTWARE=1;EGL_PLATFORM=surfaceless")
add_executable(toolkit-resize-client visuals/toolkit_client.cpp)
target_link_libraries(toolkit-resize-client PRIVATE Danphe::Toolkit)
# The GTK clients activate portal and gvfs services on the session bus.
danphe_add_test(window_visual_toolkit_test danphe-wayland-input danphe-wayland-shell
    danphe-decoration danphe-render PkgConfig::WaylandClient)
target_compile_definitions(window_visual_toolkit_test PRIVATE
    TOOLKIT_RESIZE_CLIENT="$<TARGET_FILE:toolkit-resize-client>"
    ELECTRON_VISUAL_CLIENT="${CMAKE_CURRENT_SOURCE_DIR}/visuals/electron_client.js")
add_dependencies(window_visual_toolkit_test toolkit-resize-client)
set_tests_properties(window_visual_toolkit_test PROPERTIES TIMEOUT 70
    ENVIRONMENT "LIBGL_ALWAYS_SOFTWARE=1;EGL_PLATFORM=surfaceless")

if(DANPHE_ENABLE_XWAYLAND)
    danphe_add_test(xwayland_test danphe-xwayland danphe-wayland-shell danphe-wayland-input danphe-render danphe-decoration PkgConfig::WaylandClient)
    add_executable(xwayland-startup-fault manual/xwayland_startup_fault.cpp)
    target_compile_definitions(xwayland_test PRIVATE XWAYLAND_FAULT_PATH="$<TARGET_FILE:xwayland-startup-fault>")
    add_executable(x11-test-client xwayland/x11_client.cpp)
    target_link_libraries(x11-test-client PRIVATE PkgConfig::Xcb)
    target_compile_definitions(xwayland_test PRIVATE X11_TEST_CLIENT="$<TARGET_FILE:x11-test-client>"
        GTK_DND_CLIENT="${CMAKE_CURRENT_SOURCE_DIR}/dnd/gtk_client.py")
    add_dependencies(xwayland_test xwayland-startup-fault x11-test-client)
    set_tests_properties(xwayland_test PROPERTIES TIMEOUT 90 ENVIRONMENT "LIBGL_ALWAYS_SOFTWARE=1;EGL_PLATFORM=surfaceless")
endif()

danphe_add_test(display_runtime_test danphe-display-runtime danphe-session)

danphe_add_test(capture_pixel_test danphe-render)
danphe_add_test(render_internals_test danphe-render PkgConfig::Gbm PkgConfig::Libdrm)
set_tests_properties(render_internals_test PROPERTIES ENVIRONMENT "LIBGL_ALWAYS_SOFTWARE=1;EGL_PLATFORM=surfaceless")
set_tests_properties(capture_pixel_test PROPERTIES ENVIRONMENT "LIBGL_ALWAYS_SOFTWARE=1;EGL_PLATFORM=surfaceless")
danphe_add_test(desk_switch_pixel_test danphe-scene danphe-render)
set_tests_properties(desk_switch_pixel_test PROPERTIES ENVIRONMENT "LIBGL_ALWAYS_SOFTWARE=1;EGL_PLATFORM=surfaceless")
danphe_add_test(overview_pixel_test danphe-scene danphe-render)
set_tests_properties(overview_pixel_test PROPERTIES ENVIRONMENT "LIBGL_ALWAYS_SOFTWARE=1;EGL_PLATFORM=surfaceless")
danphe_add_test(wallpaper_pixel_test danphe-scene danphe-render)
set_tests_properties(wallpaper_pixel_test PROPERTIES ENVIRONMENT "LIBGL_ALWAYS_SOFTWARE=1;EGL_PLATFORM=surfaceless")
set_tests_properties(image_capture_test PROPERTIES TIMEOUT 15)


danphe_add_test(damage_test danphe-compositor-core)
danphe_add_test(damage_pixel_test danphe-scene danphe-render)
set_tests_properties(damage_pixel_test PROPERTIES ENVIRONMENT "LIBGL_ALWAYS_SOFTWARE=1;EGL_PLATFORM=surfaceless")
danphe_add_test(damage_gbm_test danphe-scene danphe-render PkgConfig::Gbm)
danphe_add_test(dmabuf_format_gbm_test danphe-render PkgConfig::Gbm)
danphe_add_test(capture_dmabuf_gbm_test danphe-render PkgConfig::Gbm PkgConfig::Libdrm)

danphe_add_test(idle_notify_protocol_test danphe-wayland-input PkgConfig::WaylandClient)

danphe_add_test(auth_controller_test danphe-auth)
danphe_add_test(switcher_view_test danphe-switcher)
danphe_add_test(shell_test danphe-shell danphe-computer-control danphe-session
    danphe-wayland-input)
target_sources(shell_test PRIVATE ${PROJECT_SOURCE_DIR}/src/core/computer_control_environment.cpp)
danphe_add_test(shell_gpu_pixel_test danphe-shell danphe-render)
set_tests_properties(shell_gpu_pixel_test PROPERTIES ENVIRONMENT "LIBGL_ALWAYS_SOFTWARE=1;EGL_PLATFORM=surfaceless")
add_executable(danphe-shell-memory-bench manual/shell_memory_bench.cpp)
target_include_directories(danphe-shell-memory-bench PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
target_link_libraries(danphe-shell-memory-bench PRIVATE danphe-shell-osd danphe-shell-dock-view
    danphe-shell-wallpaper danphe-shell-launchpad-view danphe-shell-notification-view danphe-shell-notification
    danphe-shell-screenshot
    danphe-decoration danphe-render danphe-test-loop)
danphe_add_test(panel_gpu_pixel_test danphe-auth danphe-render)
target_include_directories(panel_gpu_pixel_test PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
set_tests_properties(panel_gpu_pixel_test PROPERTIES ENVIRONMENT "LIBGL_ALWAYS_SOFTWARE=1;EGL_PLATFORM=surfaceless")
danphe_add_test(switcher_gpu_pixel_test danphe-switcher danphe-render)
set_tests_properties(switcher_gpu_pixel_test PROPERTIES ENVIRONMENT "LIBGL_ALWAYS_SOFTWARE=1;EGL_PLATFORM=surfaceless")
danphe_add_test(auth_ui_test danphe-auth)
target_compile_definitions(auth_ui_test PRIVATE DANPHE_PO_DIR="${PROJECT_SOURCE_DIR}/po")
danphe_add_test(greetd_backend_test danphe-auth)
danphe_add_test(screen_saver_service_test danphe-session)
danphe_add_test(applications_service_test danphe-session)

danphe_add_test(window_debug_service_test danphe-session)

danphe_add_test(sleep_lock_test danphe-session)

danphe_add_test(power_button_test danphe-session)

danphe_add_test(input_method_protocol_test danphe-wayland-input PkgConfig::WaylandClient)
set_tests_properties(input_method_protocol_test PROPERTIES TIMEOUT 45)

add_executable(input_method_settings_test input_method_settings_test.cpp)
target_include_directories(input_method_settings_test PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
target_link_libraries(input_method_settings_test PRIVATE danphe-input-method-settings
    GTest::gtest_main)
add_test(NAME input_method_settings_test COMMAND input_method_settings_test)

add_executable(input_method_launched_client input_method/launched_client.cpp)
target_link_libraries(input_method_launched_client PRIVATE PkgConfig::WaylandClient)
danphe_add_test(input_method_launcher_test danphe-wayland-input
    danphe-wayland-private-shell PkgConfig::WaylandClient)
target_compile_definitions(input_method_launcher_test PRIVATE
    DANPHE_LAUNCHED_CLIENT="$<TARGET_FILE:input_method_launched_client>")
add_dependencies(input_method_launcher_test input_method_launched_client)
set_tests_properties(input_method_launcher_test PROPERTIES TIMEOUT 60)

# Sanitizer builds need a scale of about 5.
set(DANPHE_TEST_TIMEOUT_SCALE 1 CACHE STRING "Multiplier for every test's TIMEOUT")
if(NOT DANPHE_TEST_TIMEOUT_SCALE EQUAL 1)
    get_directory_property(danphe_all_tests TESTS)
    foreach(test ${danphe_all_tests})
        get_test_property(${test} TIMEOUT timeout)
        if(timeout AND NOT timeout STREQUAL "NOTFOUND")
            math(EXPR scaled "${timeout} * ${DANPHE_TEST_TIMEOUT_SCALE}")
            set_tests_properties(${test} PROPERTIES TIMEOUT ${scaled})
        endif()
    endforeach()
endif()

add_subdirectory(shell)

# The last test fails when a test left a process behind or ran outside the
# launcher; ctest runs it after every other test, also when only some are
# chosen.
add_test(NAME isolation-start COMMAND ${DANPHE_PYTHON} ${CMAKE_CURRENT_SOURCE_DIR}/isolate.py
    --start ${DANPHE_TEST_RECORD})
add_test(NAME isolation-check
    COMMAND ${DANPHE_PYTHON} ${CMAKE_CURRENT_SOURCE_DIR}/isolate.py --check ${DANPHE_TEST_RECORD}/writes.log
        --since ${DANPHE_TEST_RECORD}/since --ctest ${CMAKE_CTEST_COMMAND} ${CMAKE_BINARY_DIR})
set_tests_properties(isolation-start PROPERTIES FIXTURES_SETUP isolation)
set_tests_properties(isolation-check PROPERTIES FIXTURES_CLEANUP isolation)
foreach(directory ${CMAKE_CURRENT_SOURCE_DIR} ${CMAKE_CURRENT_SOURCE_DIR}/shell)
    get_property(tests DIRECTORY ${directory} PROPERTY TESTS)
    list(REMOVE_ITEM tests isolation-start isolation-check)
    set_property(TEST ${tests} DIRECTORY ${directory} APPEND PROPERTY FIXTURES_REQUIRED isolation)
endforeach()
