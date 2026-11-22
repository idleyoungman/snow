/* See netclient.h */

#include <Devices.h>
#include <string.h>

#include "netclient.h"

/* Seconds MacTCP waits for a connection and for data */
#define WAIT 20

static char gStreamBuffer[8192];

ip_addr NetParseAddress(const char *text)
{
    unsigned long address = 0;
    int part, i;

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

OSErr NetOpen(short *driver, ip_addr *ourAddress)
{
    GetAddrParamBlock pb;
    OSErr err = OpenDriver("\p.IPP", driver);

    if (err != noErr)
        return err;
    memset(&pb, 0, sizeof pb);
    pb.ioCRefNum = *driver;
    pb.csCode = ipctlGetAddr;
    err = PBControlSync((ParmBlkPtr)&pb);
    if (err != noErr)
        return err;
    *ourAddress = pb.ourAddress;
    return pb.ourAddress == 0 ? netNoAddress : noErr;
}

/* --- DNS --- */

static unsigned char gQuery[300];

/* The query for NAME (type A, class IN), and its length */
static int BuildQuery(const char *name)
{
    int n = 13, label = 12;

    memset(gQuery, 0, 12);
    gQuery[0] = 0x12; /* id */
    gQuery[1] = 0x34;
    gQuery[2] = 0x01; /* recursion desired */
    gQuery[5] = 1;    /* one question */
    for (;; name++) {
        if (*name == '.' || *name == 0) {
            gQuery[label] = (unsigned char)(n - label - 1);
            label = n++;
            if (*name == 0)
                break;
        } else if (n < (int)sizeof gQuery - 10) {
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

/* The index after the name at AT, which is labels and may end in a pointer */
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

/* The first A record in a reply of LENGTH bytes, or 0 */
static ip_addr FirstAddress(const unsigned char *reply, int length)
{
    int at = 12, answers, i;

    if (length < 12 || (reply[3] & 15) != 0)
        return 0;
    for (i = reply[4] << 8 | reply[5]; i > 0; i--)
        at = SkipName(reply, at, length) + 4;
    answers = reply[6] << 8 | reply[7];
    for (i = 0; i < answers && at < length; i++) {
        int type, rdlength;

        at = SkipName(reply, at, length);
        if (at + 10 > length)
            break;
        type = reply[at] << 8 | reply[at + 1];
        rdlength = reply[at + 8] << 8 | reply[at + 9];
        at += 10;
        if (type == 1 && rdlength == 4 && at + 4 <= length)
            return (unsigned long)reply[at] << 24 | (unsigned long)reply[at + 1] << 16
                | (unsigned long)reply[at + 2] << 8 | reply[at + 3];
        at += rdlength;
    }
    return 0;
}

OSErr NetLookup(short driver, ip_addr server, const char *name, ip_addr *address)
{
    UDPiopb pb;
    wdsEntry wds[2];
    StreamPtr stream;
    OSErr err;
    Ptr reply;
    int length;

    memset(&pb, 0, sizeof pb);
    pb.ioCRefNum = driver;
    pb.csCode = UDPCreate;
    pb.csParam.create.rcvBuff = gStreamBuffer;
    pb.csParam.create.rcvBuffLen = sizeof gStreamBuffer;
    err = PBControlSync((ParmBlkPtr)&pb);
    if (err != noErr || pb.ioResult != noErr)
        return pb.ioResult != noErr ? pb.ioResult : err;
    stream = pb.udpStream;

    wds[0].length = BuildQuery(name);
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
    err = pb.ioResult;

    *address = 0;
    if (err == noErr) {
        memset(&pb.csParam, 0, sizeof pb.csParam);
        pb.csCode = UDPRead;
        pb.udpStream = stream;
        pb.csParam.receive.timeOut = WAIT;
        PBControlSync((ParmBlkPtr)&pb);
        err = pb.ioResult;
        if (err == noErr) {
            reply = pb.csParam.receive.rcvBuff;
            length = pb.csParam.receive.rcvBuffLen;
            *address = FirstAddress((const unsigned char *)reply, length);
            memset(&pb.csParam, 0, sizeof pb.csParam);
            pb.csParam.receive.rcvBuff = reply;
            pb.csCode = UDPBfrReturn;
            pb.udpStream = stream;
            PBControlSync((ParmBlkPtr)&pb);
            if (*address == 0)
                err = netNoAnswer;
        }
    }

    memset(&pb.csParam, 0, sizeof pb.csParam);
    pb.csCode = UDPRelease;
    pb.udpStream = stream;
    PBControlSync((ParmBlkPtr)&pb);
    return err;
}

/* --- TCP --- */

static OSErr Tcp(TCPiopb *pb, short driver, short code, StreamPtr stream)
{
    pb->ioCompletion = NULL;
    pb->ioCRefNum = driver;
    pb->csCode = code;
    pb->tcpStream = stream;
    PBControlSync((ParmBlkPtr)pb);
    return pb->ioResult;
}

OSErr NetHttpGet(short driver, ip_addr host, unsigned short port, const char *request, char *reply,
    long size, long *length)
{
    TCPiopb pb;
    StreamPtr stream;
    wdsEntry wds[2];
    OSErr err, received;

    *length = 0;
    memset(&pb, 0, sizeof pb);
    pb.csParam.create.rcvBuff = gStreamBuffer;
    pb.csParam.create.rcvBuffLen = sizeof gStreamBuffer;
    err = Tcp(&pb, driver, TCPCreate, 0);
    if (err != noErr)
        return err;
    stream = pb.tcpStream;

    memset(&pb.csParam, 0, sizeof pb.csParam);
    pb.csParam.open.ulpTimeoutValue = WAIT;
    pb.csParam.open.ulpTimeoutAction = 1; /* abort */
    pb.csParam.open.validityFlags = timeoutValue | timeoutAction;
    pb.csParam.open.remoteHost = host;
    pb.csParam.open.remotePort = port;
    err = Tcp(&pb, driver, TCPActiveOpen, stream);

    if (err == noErr) {
        wds[0].length = strlen(request);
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
    }

    /* The end of the reply is the server closing the connection: the receive that finds it ends
       with an error, which is only an error if nothing came before it */
    while (err == noErr && *length < size) {
        long room = size - *length;

        memset(&pb.csParam, 0, sizeof pb.csParam);
        pb.csParam.receive.commandTimeoutValue = WAIT;
        pb.csParam.receive.rcvBuff = reply + *length;
        pb.csParam.receive.rcvBuffLen = room > 4096 ? 4096 : (unsigned short)room;
        received = Tcp(&pb, driver, TCPRcv, stream);
        if (received != noErr) {
            err = *length > 0 ? noErr : received;
            break;
        }
        *length += pb.csParam.receive.rcvBuffLen;
    }
    if (err == noErr && *length == 0)
        err = netNoAnswer;

    memset(&pb.csParam, 0, sizeof pb.csParam);
    pb.csParam.close.ulpTimeoutValue = WAIT;
    pb.csParam.close.ulpTimeoutAction = 1;
    pb.csParam.close.validityFlags = timeoutValue | timeoutAction;
    Tcp(&pb, driver, TCPClose, stream);
    memset(&pb.csParam, 0, sizeof pb.csParam);
    Tcp(&pb, driver, TCPRelease, stream);
    return err;
}
