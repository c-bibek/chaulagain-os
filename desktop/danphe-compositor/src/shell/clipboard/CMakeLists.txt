add_library(danphe-shell-clipboard STATIC
    clipboard_history.cpp
    clipboard_history.h
    clipboard_monitor.cpp
    clipboard_monitor.h
    clipboard_service.cpp
    clipboard_service.h
    clipboard_store.cpp
    clipboard_store.h
)
target_link_libraries(danphe-shell-clipboard PUBLIC danphe-shell-common)
