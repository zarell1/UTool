#pragma once

#include <string>

inline std::string ExtractNativeCommandId(const std::string& json)
{
    const std::string marker = "\"id\":\"";
    size_t pos = json.find(marker);
    if (pos == std::string::npos) return {};
    pos += marker.size();
    if (json.size() - pos < 33 || json[pos + 32] != '"') return {};

    const std::string id = json.substr(pos, 32);
    for (const char ch : id)
    {
        const bool hex = (ch >= '0' && ch <= '9') || (ch >= 'a' && ch <= 'f');
        if (!hex) return {};
    }
    return id;
}

inline std::string ExtractNativeCommand(const std::string& json)
{
    const std::string marker = "\"command\":\"";
    size_t pos = json.find(marker);
    if (pos == std::string::npos) return {};
    pos += marker.size();

    std::string result;
    bool escaped = false;
    for (; pos < json.size(); ++pos)
    {
        const char ch = json[pos];
        if (escaped)
        {
            switch (ch)
            {
            case '"': result.push_back('"'); break;
            case '\\': result.push_back('\\'); break;
            case '/': result.push_back('/'); break;
            case 'b': result.push_back('\b'); break;
            case 'f': result.push_back('\f'); break;
            case 'n': result.push_back('\n'); break;
            case 'r': result.push_back('\r'); break;
            case 't': result.push_back('\t'); break;
            default: return {};
            }
            escaped = false;
        }
        else if (ch == '\\') escaped = true;
        else if (ch == '"') return result;
        else result.push_back(ch);
    }
    return {};
}

