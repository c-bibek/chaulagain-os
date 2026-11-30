find_package(DanpheClients REQUIRED COMPONENTS accounts)

add_library(danphe-shell-app-menus STATIC
    src/shell/menubar/app_menus_model.cpp
    src/shell/menubar/app_menus_model.h
    src/shell/menubar/app_menus_view.cpp
    src/shell/menubar/app_menus_view.h
)
target_link_libraries(danphe-shell-app-menus PUBLIC danphe-shell danphe-shell-menubar
    danphe-shell-menubar-view Danphe::AccountsClient)
target_link_libraries(danphe-compositor PRIVATE danphe-shell-app-menus)
