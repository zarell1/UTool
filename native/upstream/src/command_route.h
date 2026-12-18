#pragma once

#include <algorithm>
#include <cctype>
#include <string>

struct ServerCommandRoute
{
    bool IsServerCommand = false;
    bool IsBadminCommand = false;
    std::string WireCommand;
};

inline ServerCommandRoute BuildServerCommandRoute(const std::string& command)
{
    const size_t start = command.find_first_not_of(" \t");
    if (start == std::string::npos) return {};

    const size_t end = command.find_first_of(" \t", start);
    if (end == std::string::npos) return {};

    std::string name = command.substr(start, end - start);
    std::transform(name.begin(), name.end(), name.begin(),
        [](unsigned char ch) { return static_cast<char>(std::tolower(ch)); });

    if (name == "ba") return { true, true, "_ba" + command.substr(end) };
    if (name == "say" || name == "say_team") return { true, false, name + command.substr(end) };
    return {};
}

