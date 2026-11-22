# LoopTest, built with Retro68:
#
#   cmake -S mcp/testapp -B <build folder> \
#     -DCMAKE_TOOLCHAIN_FILE=<Retro68-build>/toolchain/m68k-apple-macos/cmake/retro68.toolchain.cmake
#   make -C <build folder>
#
# which makes LoopTest.bin, a MacBinary for the MCP server's `deploy`.
cmake_minimum_required(VERSION 3.9)
project(LoopTest)

# serial_stdio.c: printf on the modem port, and the exit status as a line
add_application(LoopTest looptest.c serial_stdio.c looptest.r)

# Debug info, so that the MCP server's symbols can say the source line of an
# address, and not only the function: Retro68's `.gdb` file has line numbers
# only for what was built with -g
target_compile_options(LoopTest PRIVATE -g)
