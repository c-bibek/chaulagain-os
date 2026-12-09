# The services are Rust (Cargo.toml here), built by cargo beside CMake;
# CMake installs their data files: the stylesheets imported into the
# toolkits' own, the default sans-serif face, and what display brightness
# over DDC/CI needs.
project(danphe-services)

install(FILES appearance/gtk/gtk-3.0.css appearance/gtk/gtk-4.0.css
        DESTINATION ${CMAKE_INSTALL_DATAROOTDIR}/danphe-services/gtk)
install(FILES appearance/56-danphe-sans.conf DESTINATION ${CMAKE_INSTALL_FULL_SYSCONFDIR}/fonts/conf.d)
install(FILES brightness/60-danphe-ddc.rules DESTINATION lib/udev/rules.d)
install(FILES brightness/danphe-ddc.conf DESTINATION lib/modules-load.d)
