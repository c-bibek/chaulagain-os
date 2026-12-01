// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "text.h"

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <memory>

#include <unicode/ucasemap.h>

#include "base/i18n.h"
#include "base/strings.h"

using danphe::i18n::format;
using danphe::i18n::tr;
namespace strings = danphe::base::strings;

namespace store::text {

namespace {

bool isSeparator(char c)
{
    return strings::isAsciiWhitespace(c) || c == ',' || c == '&' || c == '(' || c == ')' || c == '-' || c == '/'
            || c == ':' || c == ';' || c == '.' || c == '!' || c == '?' || c == '"' || c == '\'';
}

std::vector<std::string> words(std::string_view text)
{
    std::vector<std::string> result;
    std::string word;
    for (const char c : text) {
        if (isSeparator(c)) {
            if (!word.empty())
                result.push_back(std::move(word));
            word.clear();
        } else {
            word += c;
        }
    }
    if (!word.empty())
        result.push_back(std::move(word));
    return result;
}

// Hiragana, katakana, the CJK ideographs and Hangul.
bool isCjk(std::string_view word)
{
    for (const char32_t code : strings::utf8ToUtf32(word)) {
        if ((code >= 0x3040 && code <= 0x30ff) || (code >= 0x3400 && code <= 0x9fff)
            || (code >= 0xac00 && code <= 0xd7af))
            return true;
    }
    return false;
}

} // namespace

std::string folded(std::string_view text)
{
    UErrorCode status = U_ZERO_ERROR;
    std::unique_ptr<UCaseMap, decltype(&ucasemap_close)> map(ucasemap_open("", U_FOLD_CASE_DEFAULT, &status),
                                                             ucasemap_close);
    if (U_FAILURE(status))
        return strings::toAsciiLower(text);
    std::string result(text.size() + 16, '\0');
    int32_t length = ucasemap_utf8FoldCase(map.get(), result.data(), int32_t(result.size()), text.data(),
                                           int32_t(text.size()), &status);
    if (status == U_BUFFER_OVERFLOW_ERROR) {
        status = U_ZERO_ERROR;
        result.assign(size_t(length), '\0');
        length = ucasemap_utf8FoldCase(map.get(), result.data(), int32_t(result.size()), text.data(),
                                       int32_t(text.size()), &status);
    }
    if (U_FAILURE(status))
        return strings::toAsciiLower(text);
    result.resize(size_t(length));
    return result;
}

bool matches(const App& app, std::string_view query)
{
    const std::vector<std::string> wanted = words(folded(query));
    if (wanted.empty())
        return true;
    const std::string haystack = folded(app.name + " " + app.summary);
    const std::vector<std::string> available = words(haystack);
    return std::all_of(wanted.begin(), wanted.end(), [&](const std::string& word) {
        if (isCjk(word))
            return haystack.find(word) != std::string::npos;
        return std::any_of(available.begin(), available.end(),
                           [&word](const std::string& candidate) { return candidate.starts_with(word); });
    });
}

std::string formatSize(int64_t bytes)
{
    if (bytes <= 0)
        return {};
    // TRANSLATORS: sizes; {size} is a number such as 840 or 12.4.
    const char* units[] = {tr("{size} bytes"), tr("{size} KB"), tr("{size} MB"), tr("{size} GB"), tr("{size} TB")};
    double value = double(bytes);
    size_t unit = 0;
    while (value >= 999.5 && unit + 1 < std::size(units)) {
        value /= 1000;
        ++unit;
    }
    char number[32];
    if (unit == 0 || value >= 99.95)
        std::snprintf(number, sizeof number, "%.0f", value);
    else
        std::snprintf(number, sizeof number, "%.1f", value);
    return format(units[unit], {{"size", number}});
}

std::vector<std::string> paragraphs(std::string_view description)
{
    std::vector<std::string> result;
    std::string paragraph;
    const auto flush = [&] {
        const std::string_view trimmed = strings::trimmed(paragraph);
        if (!trimmed.empty())
            result.emplace_back(trimmed);
        paragraph.clear();
    };
    for (std::string_view line : strings::splitViews(description, '\n')) {
        if (!line.empty() && line.back() == '\r')
            line.remove_suffix(1);
        if (strings::trimmed(line).empty()) {
            flush();
            continue;
        }
        // Lines of one paragraph run on, as in a text file wrapped by hand.
        if (!paragraph.empty())
            paragraph += ' ';
        paragraph += strings::trimmed(line);
    }
    flush();
    return result;
}

} // namespace store::text
