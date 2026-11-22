/*
 * A small MacTCP client: what a program needs to fetch a page over HTTP: open the IP driver, look
 * a name up (DNS over UDP, at a server of your choosing: MacTCP's own resolver is another matter),
 * and make one HTTP request and read the whole reply. Every call is synchronous and returns an
 * OSErr: noErr, a MacTCP error (-23000 and below), or one of these.
 */
#ifndef NETCLIENT_H
#define NETCLIENT_H

#include <MacTCP.h>

enum {
    netNoAddress = -1, /* MacTCP has no address for us (set to get one, and didn't) */
    netNoAnswer = -2,  /* no usable answer: the DNS server's, or the HTTP server's */
};

/* "a.b.c.d" as an address */
ip_addr NetParseAddress(const char *text);

/* Opens the IP driver, and gives its reference number and our address */
OSErr NetOpen(short *driver, ip_addr *ourAddress);

/* Asks the DNS server at SERVER for the first A record of NAME */
OSErr NetLookup(short driver, ip_addr server, const char *name, ip_addr *address);

/* Connects to HOST:PORT, sends REQUEST (all of it, as text), and reads the reply until the server
   closes the connection or SIZE bytes are in REPLY (which is not null terminated); LENGTH is how
   many bytes came. It is no error to get some data and then the end of the connection. */
OSErr NetHttpGet(short driver, ip_addr host, unsigned short port, const char *request, char *reply,
    long size, long *length);

#endif
