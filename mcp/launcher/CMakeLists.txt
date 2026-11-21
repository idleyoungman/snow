# SnowLaunch, built with Retro68:
#
#   cmake -S mcp/launcher -B <build folder> \
#     -DCMAKE_TOOLCHAIN_FILE=<Retro68-build>/toolchain/m68k-apple-macos/cmake/retro68.toolchain.cmake
#   make -C <build folder>
#
# which makes SnowLaunch.bin, a MacBinary for the MCP server's `deploy`.
cmake_minimum_required(VERSION 3.9)
project(SnowLaunch)

add_application(SnowLaunch snowlaunch.c snowlaunch.r)
