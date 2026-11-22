/*
 * NetTest: what the Mac can do over MacTCP, for the MCP server's `serial` tool to read.
 *
 * It opens the IP driver and asks for our address (which is when MacTCP, set to get its address
 * from a server, goes and asks for it), opens a TCP connection to NETTEST_HOST:NETTEST_PORT, sends
 * a one-line HTTP request, and prints what it gets back. Each step prints a line on the modem
 * port, and the exit status says how far it got:
 *
 *   0  connected, sent, and got an answer
 *   1  no IP driver (MacTCP isn't there)
 *   2  no address (MacTCP is set to get one, and didn't)
 *   3  couldn't create a TCP stream
 *   4  couldn't connect
 *   5  connected, but sent nothing or got no answer
 *   6  the DNS lookup got no answer (only with NETTEST_DNS_SERVER)
 *
 * With NETTEST_DNS_SERVER, it first sends a DNS query for NETTEST_DNS_NAME to that server over
 * UDP, and prints the addresses in the answer; with an empty NETTEST_HOST it then connects to the
 * first of them.
 *
 * Build it with -DNETTEST_HOST=\"a.b.c.d\" -DNETTEST_PORT=n (see CMakeLists.txt).
 */

#include <Devices.h>
#include <MacTCP.h>
#include <stdio.h>
#include <string.h>

#include "serial_stdio.h"

#ifndef NETTEST_HOST
#define NETTEST_HOST "10.0.0.1"
#endif
#ifndef NETTEST_PORT
#define NETTEST_PORT 80
#endif

#ifndef NETTEST_DNS_NAME
#define NETTEST_DNS_NAME "example.com"
#endif

/* Seconds MacTCP waits for a connection and for an answer */
#define WAIT 20

static char gRcvBuff[4096];
static char gReply[512];

static ip_addr ParseAddress(const char *text)
{
    unsigned long address = 0;
    int part = 0, i;

    for (i = 0; i < 4; i++) {
        part = 0;
        while (*text >= '0' && *text <= '9')
            part = part * 10 + (*text++ - '0');
        address = address << 8 | (unsigned long)(part & 255);
        if (*text == '.')
            text++;
    }
    return address;
}

static void Show(const char *what, unsigned long address)
{
    printf("%s %d.%d.%d.%d\n", what, (int)(address >> 24 & 255), (int)(address >> 16 & 255),
        (int)(address >> 8 & 255), (int)(address & 255));
}

#ifdef NETTEST_DNS_SERVER
static unsigned char gQuery[300];

/* Writes the question for NAME (type A, class IN) after the 12 byte header, and returns the
   length of the query */
static int BuildQuery(const char *name)
{
    int n = 12, label = 12;

    memset(gQuery, 0, 12);
    gQuery[0] = 0x12; /* id */
    gQuery[1] = 0x34;
    gQuery[2] = 0x01; /* recursion desired */
    gQuery[5] = 1;    /* one question */
    n = 13;
    for (;; name++) {
        if (*name == '.' || *name == 0) {
            gQuery[label] = (unsigned char)(n - label - 1);
            label = n++;
            if (*name == 0)
                break;
        } else {
            gQuery[n++] = (unsigned char)*name;
        }
    }
    gQuery[label] = 0; /* the root label ends the name */
    n = label + 1;
    gQuery[n++] = 0;
    gQuery[n++] = 1; /* type A */
    gQuery[n++] = 0;
    gQuery[n++] = 1; /* class IN */
    return n;
}

/* Skips a name in the answer, which is labels and may end in a pointer */
static int SkipName(const unsigned char *p, int at, int length)
{
    while (at < length) {
        if ((p[at] & 0xC0) == 0xC0)
            return at + 2;
        if (p[at] == 0)
            return at + 1;
        at += p[at] + 1;
    }
    return length;
}

/* Asks SERVER for the address of NAME; prints what it gets, and returns the first address
   (0 if there is none) */
static ip_addr Lookup(short driver, ip_addr server, const char *name)
{
    UDPiopb pb;
    wdsEntry wds[2];
    StreamPtr stream;
    OSErr err;
    int queryLength = BuildQuery(name), length, at, answers, i, rcode;
    const unsigned char *reply;
    ip_addr first = 0;

    memset(&pb, 0, sizeof pb);
    pb.ioCRefNum = driver;
    pb.csCode = UDPCreate;
    pb.csParam.create.rcvBuff = gRcvBuff;
    pb.csParam.create.rcvBuffLen = sizeof gRcvBuff;
    PBControlSync((ParmBlkPtr)&pb);
    printf("UDPCreate: err %d\n", (int)pb.ioResult);
    if (pb.ioResult != noErr)
        return 0;
    stream = pb.udpStream;

    wds[0].length = queryLength;
    wds[0].ptr = (Ptr)gQuery;
    wds[1].length = 0;
    wds[1].ptr = NULL;
    memset(&pb.csParam, 0, sizeof pb.csParam);
    pb.csCode = UDPWrite;
    pb.udpStream = stream;
    pb.csParam.send.remoteHost = server;
    pb.csParam.send.remotePort = 53;
    pb.csParam.send.wdsPtr = (Ptr)wds;
    pb.csParam.send.checkSum = true;
    PBControlSync((ParmBlkPtr)&pb);
    printf("UDPWrite %s to port 53: err %d\n", name, (int)pb.ioResult);

    if (pb.ioResult == noErr) {
        memset(&pb.csParam, 0, sizeof pb.csParam);
        pb.csCode = UDPRead;
        pb.udpStream = stream;
        pb.csParam.receive.timeOut = WAIT;
        err = PBControlSync((ParmBlkPtr)&pb);
        err = pb.ioResult;
        length = err == noErr ? pb.csParam.receive.rcvBuffLen : 0;
        printf("UDPRead: err %d, %d bytes\n", (int)err, length);
        if (length >= 12) {
            reply = (const unsigned char *)pb.csParam.receive.rcvBuff;
            rcode = reply[3] & 15;
            answers = reply[6] << 8 | reply[7];
            printf("  id %02X%02X, rcode %d, %d answers\n", reply[0], reply[1], rcode, answers);
            at = 12;
            for (i = reply[4] << 8 | reply[5]; i > 0; i--)
                at = SkipName(reply, at, length) + 4;
            for (i = 0; i < answers && at < length; i++) {
                int type, rdlength;

                at = SkipName(reply, at, length);
                type = reply[at] << 8 | reply[at + 1];
                rdlength = reply[at + 8] << 8 | reply[at + 9];
                at += 10;
                if (type == 1 && rdlength == 4 && at + 4 <= length) {
                    ip_addr a = (unsigned long)reply[at] << 24 | (unsigned long)reply[at + 1] << 16
                        | (unsigned long)reply[at + 2] << 8 | reply[at + 3];
                    Show("  answer A", a);
                    if (first == 0)
                        first = a;
                } else {
                    printf("  answer of type %d, %d bytes\n", type, rdlength);
                }
                at += rdlength;
            }
        }
        memset(&pb.csParam, 0, sizeof pb.csParam);
        pb.csParam.receive.rcvBuff = (Ptr)reply;
        pb.csCode = UDPBfrReturn;
        pb.udpStream = stream;
        if (length >= 12)
            PBControlSync((ParmBlkPtr)&pb);
    }

    memset(&pb.csParam, 0, sizeof pb.csParam);
    pb.csCode = UDPRelease;
    pb.udpStream = stream;
    PBControlSync((ParmBlkPtr)&pb);
    printf("UDPRelease: err %d\n", (int)pb.ioResult);
    return first;
}
#endif

static OSErr Tcp(TCPiopb *pb, short driver, short code, StreamPtr stream)
{
    pb->ioCompletion = NULL;
    pb->ioCRefNum = driver;
    pb->csCode = code;
    pb->tcpStream = stream;
    PBControlSync((ParmBlkPtr)pb);
    return pb->ioResult;
}

int main(void)
{
    short driver;
    OSErr err;
    GetAddrParamBlock addr;
    TCPiopb pb;
    StreamPtr stream;
    wdsEntry wds[2];
    static const char request[] = "GET / HTTP/1.0\r\nHost: macintosh\r\n\r\n";
    int status = 0, got;
    ip_addr host = ParseAddress(NETTEST_HOST);

    SerialStdioInit();
    printf("NETTEST start, target %s:%d\n", NETTEST_HOST[0] ? NETTEST_HOST : "(from DNS)",
        NETTEST_PORT);

    err = OpenDriver("\p.IPP", &driver);
    printf("open .IPP: err %d, refnum %d\n", (int)err, (int)driver);
    if (err != noErr)
        return 1;

    memset(&addr, 0, sizeof addr);
    addr.ioCRefNum = driver;
    addr.csCode = ipctlGetAddr;
    err = PBControlSync((ParmBlkPtr)&addr);
    printf("get address: err %d\n", (int)err);
    Show("our address", addr.ourAddress);
    Show("our mask", (unsigned long)addr.ourNetMask);
    if (err != noErr || addr.ourAddress == 0)
        return 2;

#ifdef NETTEST_DNS_SERVER
    {
        ip_addr found = Lookup(driver, ParseAddress(NETTEST_DNS_SERVER), NETTEST_DNS_NAME);

        printf("lookup of %s at %s: %s\n", NETTEST_DNS_NAME, NETTEST_DNS_SERVER,
            found ? "answered" : "no address");
        if (found == 0 && NETTEST_HOST[0] == 0)
            return 6;
        if (NETTEST_HOST[0] == 0)
            host = found;
    }
#endif
    memset(&pb, 0, sizeof pb);
    pb.csParam.create.rcvBuff = gRcvBuff;
    pb.csParam.create.rcvBuffLen = sizeof gRcvBuff;
    err = Tcp(&pb, driver, TCPCreate, 0);
    printf("TCPCreate: err %d\n", (int)err);
    if (err != noErr)
        return 3;
    stream = pb.tcpStream;

    memset(&pb.csParam, 0, sizeof pb.csParam);
    pb.csParam.open.ulpTimeoutValue = WAIT;
    pb.csParam.open.ulpTimeoutAction = 1; /* abort */
    pb.csParam.open.validityFlags = timeoutValue | timeoutAction;
    pb.csParam.open.remoteHost = host;
    pb.csParam.open.remotePort = NETTEST_PORT;
    err = Tcp(&pb, driver, TCPActiveOpen, stream);
    printf("TCPActiveOpen: err %d\n", (int)err);
    if (err != noErr) {
        status = 4;
    } else {
        Show("connected, from", pb.csParam.open.localHost);
        printf("  local port %d\n", (int)pb.csParam.open.localPort);

        wds[0].length = sizeof request - 1;
        wds[0].ptr = (Ptr)request;
        wds[1].length = 0;
        wds[1].ptr = NULL;
        memset(&pb.csParam, 0, sizeof pb.csParam);
        pb.csParam.send.ulpTimeoutValue = WAIT;
        pb.csParam.send.ulpTimeoutAction = 1;
        pb.csParam.send.validityFlags = timeoutValue | timeoutAction;
        pb.csParam.send.pushFlag = true;
        pb.csParam.send.wdsPtr = (Ptr)wds;
        err = Tcp(&pb, driver, TCPSend, stream);
        printf("TCPSend: err %d\n", (int)err);
        status = err == noErr ? 0 : 5;

        memset(&pb.csParam, 0, sizeof pb.csParam);
        pb.csParam.receive.commandTimeoutValue = WAIT;
        pb.csParam.receive.rcvBuff = gReply;
        pb.csParam.receive.rcvBuffLen = sizeof gReply - 1;
        err = Tcp(&pb, driver, TCPRcv, stream);
        got = err == noErr ? pb.csParam.receive.rcvBuffLen : 0;
        printf("TCPRcv: err %d, %d bytes\n", (int)err, got);
        if (got > 0) {
            gReply[got] = 0;
            printf("reply: %s\n", gReply);
        } else {
            status = 5;
        }

        memset(&pb.csParam, 0, sizeof pb.csParam);
        pb.csParam.close.ulpTimeoutValue = WAIT;
        pb.csParam.close.ulpTimeoutAction = 1;
        pb.csParam.close.validityFlags = timeoutValue | timeoutAction;
        err = Tcp(&pb, driver, TCPClose, stream);
        printf("TCPClose: err %d\n", (int)err);
    }

    memset(&pb.csParam, 0, sizeof pb.csParam);
    err = Tcp(&pb, driver, TCPRelease, stream);
    printf("TCPRelease: err %d\n", (int)err);

    printf("NETTEST done, status %d\n", status);
    return status;
}
