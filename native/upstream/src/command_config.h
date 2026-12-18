#pragma once

#include <algorithm>
#include <cctype>
#include <sstream>
#include <string>
#include <utility>
#include <vector>

struct CommandRule
{
    std::string name;
    std::string route;
    std::string replacement;
};

inline std::string CommandTrim(const std::string& value)
{
    const auto first = value.find_first_not_of(" \t\r");
    if (first == std::string::npos) return {};
    return value.substr(first, value.find_last_not_of(" \t\r") - first + 1);
}

// Lines: command = client|server|auto : replacement command. Arguments follow it.
inline bool ParseCommandRules(const std::string& content, std::vector<CommandRule>& result,
    size_t* errorLine = nullptr)
{
    std::istringstream input(content);
    std::vector<CommandRule> parsed;
    std::string line;
    size_t lineNumber = 0;
    if (errorLine) *errorLine = 0;
    while (std::getline(input, line))
    {
        ++lineNumber;
        if (lineNumber == 1 && line.compare(0, 3, "\xef\xbb\xbf") == 0) line.erase(0, 3);
        line = CommandTrim(line);
        if (line.empty() || line[0] == '#' || line[0] == ';') continue;
        if (errorLine) *errorLine = lineNumber;
        if (line.find('\0') != std::string::npos) return false;
        const auto equals = line.find('=');
        const auto colon = equals == std::string::npos ? std::string::npos : line.find(':', equals + 1);
        if (colon == std::string::npos) return false;
        CommandRule rule{CommandTrim(line.substr(0, equals)),
            CommandTrim(line.substr(equals + 1, colon - equals - 1)),
            CommandTrim(line.substr(colon + 1))};
        if (rule.name.empty() || rule.name.find_first_of(" \t\r\n;\"") != std::string::npos ||
            (rule.route != "auto" && rule.route != "client" && rule.route != "server") ||
            rule.replacement.empty() || rule.replacement.find_first_of("\r\n") != std::string::npos)
            return false;
        std::transform(rule.name.begin(), rule.name.end(), rule.name.begin(),
            [](unsigned char ch) { return static_cast<char>(std::tolower(ch)); });
        for (const auto& existing : parsed) if (existing.name == rule.name) return false;
        parsed.push_back(std::move(rule));
        if (parsed.size() > 256) return false;
    }
    result = std::move(parsed);
    if (errorLine) *errorLine = 0;
    return true;
}

inline bool ApplyCommandRule(const std::vector<CommandRule>& rules, std::string& command, std::string& route)
{
    const auto start = command.find_first_not_of(" \t");
    if (start == std::string::npos) return false;
    const auto end = command.find_first_of(" \t\r\n", start);
    std::string name = command.substr(start, end - start);
    std::transform(name.begin(), name.end(), name.begin(),
        [](unsigned char ch) { return static_cast<char>(std::tolower(ch)); });
    for (const auto& rule : rules)
    {
        if (rule.name != name) continue;
        command = rule.replacement + (end == std::string::npos ? "" : command.substr(end));
        route = rule.route;
        return true;
    }
    return false;
}
