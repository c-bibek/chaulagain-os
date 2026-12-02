# SPDX-FileCopyrightText: 2026 Chaulagain OS
# SPDX-License-Identifier: BSD-3-Clause

# Writes OUTPUT, a C++ source defining embeddedIcons(): each SVG of FILES
# ("|"-separated) as text, named by its file name without ".svg".
#   cmake -DOUTPUT=icons.cpp -DFILES="a.svg|b.svg" -P EmbedGlyphs.cmake
string(REPLACE "|" ";" FILES "${FILES}")
set(entries "")
foreach(file IN LISTS FILES)
    file(READ "${file}" svg)
    if(svg MATCHES "\\)svg\"")
        message(FATAL_ERROR "${file} holds the raw string's delimiter")
    endif()
    get_filename_component(name "${file}" NAME_WE)
    string(APPEND entries "        {\"${name}\", R\"svg(${svg})svg\"},\n")
endforeach()
file(WRITE "${OUTPUT}" "// Written by EmbedGlyphs.cmake from icons/*.svg.
#include \"icons.h\"

const std::vector<std::pair<std::string_view, std::string_view>>& embeddedIcons()
{
    static const std::vector<std::pair<std::string_view, std::string_view>> icons{
${entries}    };
    return icons;
}
")
