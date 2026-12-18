cmake_minimum_required(VERSION 3.20)
project(UToolConsoleBridge LANGUAGES C CXX)

include(CTest)

if(NOT WIN32)
    message(FATAL_ERROR "The GMod console bridge is Windows-only")
endif()

if(CMAKE_SIZEOF_VOID_P EQUAL 8)
    set(UTOOL_BRIDGE_ARCH x64)
    set(UTOOL_BRIDGE_OUTPUT bridge_injector)
else()
    set(UTOOL_BRIDGE_ARCH x86)
    set(UTOOL_BRIDGE_OUTPUT bridge_injector_x86)
endif()

add_library(utool_minhook STATIC
    vendor/minhook/src/buffer.c
    vendor/minhook/src/hook.c
    vendor/minhook/src/trampoline.c
)
if(CMAKE_SIZEOF_VOID_P EQUAL 8)
    target_sources(utool_minhook PRIVATE vendor/minhook/src/hde/hde64.c)
else()
    target_sources(utool_minhook PRIVATE vendor/minhook/src/hde/hde32.c)
endif()
target_include_directories(utool_minhook PUBLIC vendor/minhook/include PRIVATE vendor/minhook/src vendor/minhook/src/hde)
target_compile_definitions(utool_minhook PRIVATE WIN32_LEAN_AND_MEAN _WIN32_WINNT=0x0601)
if(MSVC)
    set_property(TARGET utool_minhook PROPERTY MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")
endif()

add_library(UToolBridge SHARED
    src/dllmain.cpp
    src/bridge_runtime.cpp
    src/module_enum.cpp
    src/con_hook.cpp
    ../../GeneralApp.Injector.Native/lua_runner.cpp
    ../../GeneralApp.Injector.Native/heartbeat.cpp
)
target_include_directories(UToolBridge PRIVATE
    src
    ../../GeneralApp.Injector.Native
    vendor/minhook/include
    vendor/minhook/src)
target_compile_features(UToolBridge PRIVATE cxx_std_17)
target_compile_definitions(UToolBridge PRIVATE WIN32_LEAN_AND_MEAN _WIN32_WINNT=0x0601)
if(NOT CMAKE_SIZEOF_VOID_P EQUAL 8)
    target_compile_definitions(UToolBridge PRIVATE UTOOL_X86)
endif()
target_link_libraries(UToolBridge PRIVATE utool_minhook psapi advapi32 user32)
set_target_properties(UToolBridge PROPERTIES
    PREFIX ""
    OUTPUT_NAME "${UTOOL_BRIDGE_OUTPUT}"
    RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin/bridge"
    LIBRARY_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin/bridge"
    ARCHIVE_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/lib"
)
foreach(CONFIG DEBUG RELEASE RELWITHDEBINFO MINSIZEREL)
    set_target_properties(UToolBridge PROPERTIES
        RUNTIME_OUTPUT_DIRECTORY_${CONFIG} "${CMAKE_BINARY_DIR}/bin/bridge"
        LIBRARY_OUTPUT_DIRECTORY_${CONFIG} "${CMAKE_BINARY_DIR}/bin/bridge"
        ARCHIVE_OUTPUT_DIRECTORY_${CONFIG} "${CMAKE_BINARY_DIR}/lib")
endforeach()
if(MSVC)
    target_compile_options(UToolBridge PRIVATE /W3 /utf-8)
    set_property(TARGET UToolBridge PROPERTY MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")
endif()

if(BUILD_TESTING)
    add_executable(utool_command_route_test tests/command_route_test.cpp)
    target_include_directories(utool_command_route_test PRIVATE src)
    target_compile_features(utool_command_route_test PRIVATE cxx_std_17)
    if(MSVC)
        target_compile_options(utool_command_route_test PRIVATE /W4 /utf-8)
        set_property(TARGET utool_command_route_test PROPERTY MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")
    endif()
    add_test(NAME utool_command_route COMMAND utool_command_route_test)

    add_executable(utool_console_log_transport_test
        tests/console_log_transport_test.cpp
        src/bridge_runtime.cpp)
    target_include_directories(utool_console_log_transport_test PRIVATE src)
    target_compile_features(utool_console_log_transport_test PRIVATE cxx_std_17)
    target_compile_definitions(utool_console_log_transport_test PRIVATE UNICODE _UNICODE WIN32_LEAN_AND_MEAN _WIN32_WINNT=0x0601)
    if(MSVC)
        target_compile_options(utool_console_log_transport_test PRIVATE /W4 /utf-8)
        set_property(TARGET utool_console_log_transport_test PROPERTY MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")
    endif()
    add_test(NAME utool_console_log_transport COMMAND utool_console_log_transport_test)
endif()
