#include <cstdio>
#include <string>
#include "command_payload.h"
#include "command_route.h"
#include "command_config.h"

static bool Expect(const char* name, const ServerCommandRoute& route, bool isServer, bool isBadmin, const std::string& wire)
{
    if (route.IsServerCommand == isServer && route.IsBadminCommand == isBadmin && route.WireCommand == wire) return true;
    std::fprintf(stderr, "[route-test] failed: %s\n", name);
    return false;
}

int main()
{
    std::vector<CommandRule> rules;
    if (!ParseCommandRules("\xef\xbb\xbf# example\nhello = server : say Hello\nba = auto : ba\n", rules)) return 1;
    std::string configured = "  HELLO   world";
    std::string configuredRoute;
    if (!ApplyCommandRule(rules, configured, configuredRoute) || configured != "say Hello   world" || configuredRoute != "server") return 1;
    if (ParseCommandRules("hello = invalid : say hi", rules) || rules.size() != 2) return 1;
    if (ParseCommandRules("hello=client:echo\nHELLO=server:say", rules)) return 1;
    if (!ParseCommandRules("", rules) || !rules.empty()) return 1;
    const std::string raw = u8"  echo  2 + 2 = 4  \"B C\" C:\\Temp  Привет  ";
    const std::string json = u8"{\"id\":\"0123456789abcdef0123456789abcdef\",\"command\":\"  echo  2 + 2 = 4  \\\"B C\\\" C:\\\\Temp  Привет  \"}";
    if (ExtractNativeCommandId(json) != "0123456789abcdef0123456789abcdef" ||
        !ExtractNativeCommandId("{\"id\":\"0123456789abcdef0123456789abcdeg\"}").empty())
    {
        std::fprintf(stderr, "[route-test] failed: validated native dispatch id\n");
        return 1;
    }
    if (ExtractNativeCommand(json) != raw)
    {
        std::fprintf(stderr, "[route-test] failed: JSON full-line/UTF-8 round trip\n");
        return 1;
    }
    if (ExtractNativeCommand("{\"command\":\"say\\tПривет\\nследующая строка\"}") != u8"say\tПривет\nследующая строка")
    {
        std::fprintf(stderr, "[route-test] failed: JSON control escape round trip\n");
        return 1;
    }
    if (!Expect("uppercase BA with leading and repeated spaces",
        BuildServerCommandRoute("  BA   2 + 2 = 4"), true, true, "_ba   2 + 2 = 4")) return 1;
    if (!Expect("say command with complete text",
        BuildServerCommandRoute("SAY 2 + 2 = 4"), true, false, "say 2 + 2 = 4")) return 1;
    if (!Expect("say_team repeated spaces",
        BuildServerCommandRoute("say_team 2  + 2"), true, false, "say_team 2  + 2")) return 1;
    if (!Expect("ordinary command remains a client command",
        BuildServerCommandRoute("status  2"), false, false, "")) return 1;
    if (!Expect("BA without arguments stays a client command",
        BuildServerCommandRoute("BA"), false, false, "")) return 1;
    std::puts("[route-test] OK");
    return 0;
}
