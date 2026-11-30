add_executable(danphe-toolkit-demo
    demo/main.cpp
)

target_link_libraries(danphe-toolkit-demo PRIVATE danphe-toolkit)

add_executable(danphe-toolkit-gallery
    gallery/main.cpp
)

target_link_libraries(danphe-toolkit-gallery PRIVATE danphe-toolkit)
