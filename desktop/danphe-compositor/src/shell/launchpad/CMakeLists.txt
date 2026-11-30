add_library(danphe-shell-launchpad STATIC
    launchpad.cpp
    launchpad.h
    launchpad_model.cpp
    launchpad_model.h
)
target_link_libraries(danphe-shell-launchpad PUBLIC danphe-shell-dock)
