# SPDX-FileCopyrightText: 2026 Chaulagain OS
# SPDX-License-Identifier: BSD-3-Clause

# Writes OUTPUT, a C++ source defining storeGlyphs(): each SVG of FILES
# ("|"-separated) as text, named "store-" and its file name without ".svg".
#   cmake -DOUTPUT=glyphs.cpp -DFILES="a.svg|b.svg" -P EmbedGlyphs.cmake
string(REPLACE "|" ";" FILES "${FILES}")
set(entries "")
foreach(file IN LISTS FILES)
    file(READ "${file}" svg)
    if(svg MATCHES "\\)svg\"")
        message(FATAL_ERROR "${file} holds the raw string's delimiter")
    endif()
    get_filename_component(name "${file}" NAME_WE)
    string(APPEND entries "        {\"store-${name}\", R\"svg(${svg})svg\"},\n")
endforeach()
file(WRITE "${OUTPUT}.new" "// Written by EmbedGlyphs.cmake from glyphs/*.svg.
#include \"glyphs.h\"

namespace store {

const std::vector<std::pair<std::string_view, std::string_view>>& storeGlyphs()
{
    static const std::vector<std::pair<std::string_view, std::string_view>> glyphs{
${entries}    };
    return glyphs;
}

} // namespace store
")
file(COPY_FILE "${OUTPUT}.new" "${OUTPUT}" ONLY_IF_DIFFERENT)
file(REMOVE "${OUTPUT}.new")
