/*
 * stdout and stderr on the modem port, and the exit status as a line, for a
 * Retro68 program that the Snow MCP server's `serial` tool is to read: add
 * this file to the program, and call SerialStdioInit() first in main().
 * `printf` then writes to the port, a newline as a carriage return, and the
 * program's end, `return n` from main or `exit(n)`, writes the line
 * "EXIT n", which the tool reports as the exit status.
 *
 * Retro68's libretro calls _consolewrite for what is written to stdout and
 * stderr, and _exit when the program ends; both can be replaced, and here
 * they are. Without a console, writes would otherwise be dropped.
 *
 * A program that crashes or hangs has written what it printed (it is
 * unbuffered), and no EXIT line: the tool says the status is null.
 */

#include <Devices.h>
#include <Processes.h>
#include <Serial.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "serial_stdio.h"
#include <sys/types.h>

/* 0 until the driver is open; the driver's reference number is negative */
static short gPort;

void SerialStdioInit(void)
{
    if (OpenDriver("\p.AOut", &gPort) != noErr) {
        gPort = 0;
        return;
    }
    SerReset(gPort, baud9600 + data8 + noParity + stop10);
    /* What is printed is out before anything that goes wrong after it */
    setvbuf(stdout, NULL, _IONBF, 0);
    setvbuf(stderr, NULL, _IONBF, 0);
}

static void PortWrite(const char *bytes, long count)
{
    ParamBlockRec pb;

    if (gPort == 0 || count == 0)
        return;
    pb.ioParam.ioCompletion = NULL;
    pb.ioParam.ioRefNum = gPort;
    pb.ioParam.ioBuffer = (Ptr)bytes;
    pb.ioParam.ioReqCount = count;
    pb.ioParam.ioPosMode = 0;
    PBWriteSync(&pb);
}

ssize_t _consolewrite(int fd, const void *buf, size_t count)
{
    const char *in = buf;
    char out[128];
    size_t done = 0;

    while (done < count) {
        size_t n = 0;
        /* A Mac line ends with a carriage return */
        while (done < count && n < sizeof out)
            out[n++] = in[done] == '\n' ? '\r' : in[done], done++;
        PortWrite(out, n);
    }
    return count;
}

ssize_t _consoleread(int fd, void *buf, size_t count)
{
    return -1;
}

void _exit(int status)
{
    char line[16];
    int n = 0;
    unsigned int digits;
    char reversed[12];
    int r = 0;

    memcpy(line, "EXIT ", 5);
    n = 5;
    if (status < 0) {
        line[n++] = '-';
        digits = -(unsigned int)status;
    } else {
        digits = status;
    }
    do {
        reversed[r++] = '0' + digits % 10;
        digits /= 10;
    } while (digits != 0);
    while (r > 0)
        line[n++] = reversed[--r];
    line[n++] = '\r';
    PortWrite(line, n);
    ExitToShell();
    for (;;)
        ;
}
