# Cross-build toolchain for the macOS arm64 DMG, built on Windows.
# Reuses the Zig wrappers of the Rustyshine release scripts and adds install_name_tool,
# which CMake requires on Darwin as soon as SDL2 enables Objective-C. It goes to the cache:
# SDL2 declares an old cmake_minimum_required, so find_program ignores a plain variable.
include("$ENV{RUSTYLIGHT_RUSTYSHINE_RELEASE}/macos-toolchain.cmake")
file(TO_CMAKE_PATH "$ENV{RUSTYLIGHT_INSTALL_NAME_TOOL}" _rustylight_install_name_tool)
set(CMAKE_INSTALL_NAME_TOOL "${_rustylight_install_name_tool}" CACHE FILEPATH "install_name_tool" FORCE)
