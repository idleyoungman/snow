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

# NetTest: opens a TCP connection over MacTCP and reports on the modem port (see nettest.c);
# the host and port it connects to are chosen at build time:
#
#   cmake ... -DNETTEST_HOST=192.168.1.5 -DNETTEST_PORT=8765
set(NETTEST_HOST "10.0.0.1" CACHE STRING "Where NetTest connects to")
set(NETTEST_PORT "80" CACHE STRING "The port NetTest connects to")
# With NETTEST_DNS_SERVER, NetTest first looks NETTEST_DNS_NAME up there over UDP, and with an
# empty NETTEST_HOST connects to what it finds:
#
#   cmake ... -DNETTEST_DNS_SERVER=1.1.1.1 -DNETTEST_DNS_NAME=example.com -DNETTEST_HOST=
set(NETTEST_DNS_SERVER "" CACHE STRING "A DNS server for NetTest to query")
set(NETTEST_DNS_NAME "example.com" CACHE STRING "The name NetTest looks up")
add_application(NetTest nettest.c serial_stdio.c)
target_compile_definitions(NetTest PRIVATE
    NETTEST_HOST="${NETTEST_HOST}" NETTEST_PORT=${NETTEST_PORT}
    NETTEST_DNS_NAME="${NETTEST_DNS_NAME}")
if(NETTEST_DNS_SERVER)
    target_compile_definitions(NetTest PRIVATE NETTEST_DNS_SERVER="${NETTEST_DNS_SERVER}")
endif()

# Weather: a sample application, the current weather for a city from Open-Meteo, over MacTCP
# (netclient.c), read with jsmn (jsmn.h, MIT, https://github.com/zserge/jsmn). The DNS server it
# asks:
#
#   cmake ... -DWEATHER_DNS_SERVER=1.1.1.1
set(WEATHER_DNS_SERVER "1.1.1.1" CACHE STRING "The DNS server Weather asks")
add_application(Weather weather.c netclient.c serial_stdio.c)
target_compile_definitions(Weather PRIVATE WEATHER_DNS_SERVER="${WEATHER_DNS_SERVER}")

# RustHello: Hello World in Rust. hello.rs is compiled to hello.c / hello.h by Eurydice (see
# rusthello/build-rust.sh, which commits its output here) and built in as C.
add_application(RustHello rusthello/main.c rusthello/gen/hello.c)
target_include_directories(RustHello PRIVATE rusthello/gen rusthello/eurydice)
# The glue's endianness macros (le16toh...) come from Retro68's sys/endian.h, not the Apple one
# that <endian.h> is
target_compile_options(RustHello PRIVATE -include sys/endian.h)
target_compile_definitions(RustHello PRIVATE __USE_SYSTEM_ENDIAN_H__)

# RustHelloNative: the same, with the Rust compiled by rustc to 68k (rusthello/native, target
# m68k-unknown-none-elf) instead of through Eurydice and C. Build the object first, with the
# nightly that has the target (see build.sh for why an object, and not a library):
#
#   rusthello/native/build.sh <folder>
#   cmake ... -DRUSTHELLO_NATIVE_OBJ=<folder>/rusthello.o
set(RUSTHELLO_NATIVE_OBJ "" CACHE FILEPATH "rusthello.o, from rusthello/native/build.sh")
if(RUSTHELLO_NATIVE_OBJ)
    add_application(RustHelloNative rusthello/main.c ${RUSTHELLO_NATIVE_OBJ})
    target_compile_definitions(RustHelloNative PRIVATE RUSTHELLO_NATIVE)
    set_source_files_properties(${RUSTHELLO_NATIVE_OBJ} PROPERTIES EXTERNAL_OBJECT true GENERATED true)
endif()

# QDTest: draws known shapes with QuickDraw, for mcp/tests/quickdraw.rs to check with `pixels`
add_application(QDTest qdtest.c)
