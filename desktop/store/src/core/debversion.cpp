// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "debversion.h"

#include <cstddef>
#include <cstdint>

namespace store::debversion {

namespace {

struct Parts
{
    uint64_t epoch = 0;
    std::string_view upstream;
    std::string_view revision;
};

bool isDigit(char c)
{
    return c >= '0' && c <= '9';
}

bool isLetter(char c)
{
    return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z');
}

// The epoch is what comes before the first colon, the revision what comes
// after the last hyphen. An epoch that is not a number counts as 0.
Parts split(std::string_view version)
{
    Parts parts;
    const size_t colon = version.find(':');
    if (colon != std::string_view::npos) {
        uint64_t epoch = 0;
        bool valid = colon > 0;
        for (size_t i = 0; i < colon && valid; ++i) {
            valid = isDigit(version[i]) && epoch < UINT64_MAX / 10;
            epoch = epoch * 10 + uint64_t(version[i] - '0');
        }
        parts.epoch = valid ? epoch : 0;
        version.remove_prefix(colon + 1);
    }
    const size_t hyphen = version.rfind('-');
    if (hyphen != std::string_view::npos) {
        parts.revision = version.substr(hyphen + 1);
        version = version.substr(0, hyphen);
    }
    parts.upstream = version;
    return parts;
}

// Where a character sorts among the non-digits: the end of the text and
// digits as 0, "~" before them, letters by their code, then the rest.
int order(char c)
{
    if (isDigit(c) || c == '\0')
        return 0;
    if (isLetter(c))
        return int(static_cast<unsigned char>(c));
    if (c == '~')
        return -1;
    return int(static_cast<unsigned char>(c)) + 256;
}

int compareFragment(std::string_view a, std::string_view b)
{
    size_t i = 0;
    size_t j = 0;
    const auto at = [](std::string_view text, size_t index) { return index < text.size() ? text[index] : '\0'; };
    while (i < a.size() || j < b.size()) {
        // The non-digit runs, character by character.
        while ((i < a.size() && !isDigit(a[i])) || (j < b.size() && !isDigit(b[j]))) {
            const int left = order(at(a, i));
            const int right = order(at(b, j));
            if (left != right)
                return left - right;
            ++i;
            ++j;
        }
        // The digit runs, by value.
        while (at(a, i) == '0')
            ++i;
        while (at(b, j) == '0')
            ++j;
        int firstDifference = 0;
        while (isDigit(at(a, i)) && isDigit(at(b, j))) {
            if (!firstDifference)
                firstDifference = at(a, i) - at(b, j);
            ++i;
            ++j;
        }
        if (isDigit(at(a, i)))
            return 1;
        if (isDigit(at(b, j)))
            return -1;
        if (firstDifference)
            return firstDifference;
    }
    return 0;
}

} // namespace

int compare(std::string_view a, std::string_view b)
{
    const Parts left = split(a);
    const Parts right = split(b);
    if (left.epoch != right.epoch)
        return left.epoch < right.epoch ? -1 : 1;
    if (const int upstream = compareFragment(left.upstream, right.upstream))
        return upstream;
    return compareFragment(left.revision, right.revision);
}

} // namespace store::debversion
