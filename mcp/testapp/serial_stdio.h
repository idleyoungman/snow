/* See serial_stdio.c: stdout, stderr and the exit status on the modem port */
#ifndef SERIAL_STDIO_H
#define SERIAL_STDIO_H

/* Opens the modem port and makes stdout and stderr unbuffered: call it first
   in main() */
void SerialStdioInit(void);

#endif
