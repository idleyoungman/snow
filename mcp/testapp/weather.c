/*
 * Weather: a sample classic Mac application that shows the current weather for a city, fetched
 * over MacTCP from Open-Meteo (https://open-meteo.com, free, no key, plain HTTP) and read with
 * jsmn. The City menu picks the city, File > Refresh (Command-R) fetches again.
 *
 * What it shows about the pieces: netclient.c (the driver, a DNS lookup over UDP, one HTTP
 * request), jsmn.h (a JSON tokenizer: no allocation, and it never converts a number: the text of
 * "6.1" is shown as it is), and the Toolbox on the other side: a window, menus, an event loop.
 *
 * It also writes a line per fetch on the modem port (serial_stdio.c), for the MCP server's
 * `serial` tool: the weather it found, or why it found none.
 *
 * Build: -DWEATHER_DNS_SERVER=\"a.b.c.d\" chooses the DNS server it asks (default 1.1.1.1).
 */

#include <Devices.h>
#include <Dialogs.h>
#include <Events.h>
#include <Fonts.h>
#include <Menus.h>
#include <Quickdraw.h>
#include <TextEdit.h>
#include <ToolUtils.h>
#include <Windows.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "jsmn.h"
#include "netclient.h"
#include "serial_stdio.h"

#ifndef WEATHER_DNS_SERVER
#define WEATHER_DNS_SERVER "1.1.1.1"
#endif

#define HOST "api.open-meteo.com"

/* The degree sign in Mac Roman, as a string to put next to other text without it becoming part of
   a hex escape */
#define DEGREE "\xA1"

/* --- Cities --- */

typedef struct {
    const char *name;
    const char *latitude;
    const char *longitude;
} City;

static const City kCities[] = {
    { "Seattle", "47.61", "-122.33" },
    { "New York", "40.71", "-74.01" },
    { "London", "51.51", "-0.13" },
    { "Tokyo", "35.68", "139.69" },
    { "Sydney", "-33.87", "151.21" },
    { "Reykjavik", "64.15", "-21.94" },
};
#define CITY_COUNT ((int)(sizeof kCities / sizeof kCities[0]))

/* WMO weather interpretation codes, as Open-Meteo gives them */
static const char *ConditionName(int code)
{
    switch (code) {
    case 0: return "Clear sky";
    case 1: return "Mainly clear";
    case 2: return "Partly cloudy";
    case 3: return "Overcast";
    case 45: case 48: return "Fog";
    case 51: case 53: case 55: return "Drizzle";
    case 56: case 57: return "Freezing drizzle";
    case 61: case 63: case 65: return "Rain";
    case 66: case 67: return "Freezing rain";
    case 71: case 73: case 75: return "Snow";
    case 77: return "Snow grains";
    case 80: case 81: case 82: return "Rain showers";
    case 85: case 86: return "Snow showers";
    case 95: return "Thunderstorm";
    case 96: case 99: return "Thunderstorm with hail";
    default: return "Unknown";
    }
}

static const char *Compass(int degrees)
{
    static const char *const names[] = { "N", "NE", "E", "SE", "S", "SW", "W", "NW" };

    return names[((degrees % 360 + 360) % 360 + 22) / 45 % 8];
}

/* --- JSON --- */

#define MAX_TOKENS 64

static jsmntok_t gTokens[MAX_TOKENS];
static const char *gBody;

/* The index of the token after the one at I and everything inside it */
static int Skip(int i)
{
    int children = gTokens[i].size;

    i++;
    while (children-- > 0)
        i = Skip(i);
    return i;
}

/* The value of KEY in the object at OBJECT, as a token index, or -1 */
static int Find(int object, const char *key)
{
    int i = object + 1, pairs = gTokens[object].size;
    int length = (int)strlen(key);

    if (gTokens[object].type != JSMN_OBJECT)
        return -1;
    while (pairs-- > 0) {
        if (gTokens[i].type == JSMN_STRING && gTokens[i].end - gTokens[i].start == length
            && memcmp(gBody + gTokens[i].start, key, length) == 0)
            return i + 1;
        i = Skip(i + 1);
    }
    return -1;
}

static void Text(int token, char *to, int size)
{
    int n = gTokens[token].end - gTokens[token].start;

    if (n >= size)
        n = size - 1;
    memcpy(to, gBody + gTokens[token].start, n);
    to[n] = 0;
}

/* "6.1" as tenths, 61, without a floating point number: "-0.5" is -5, and "12" is 120 */
static int Tenths(const char *text)
{
    int negative = *text == '-', whole = 0, tenth = 0;

    if (negative)
        text++;
    while (*text >= '0' && *text <= '9')
        whole = whole * 10 + (*text++ - '0');
    if (*text == '.' && text[1] >= '0' && text[1] <= '9')
        tenth = text[1] - '0';
    return negative ? -(whole * 10 + tenth) : whole * 10 + tenth;
}

/* --- What the window shows --- */

typedef struct {
    int have; /* the fields below are there */
    int tenthsC;
    char wind[16]; /* km/h, as the text of the number */
    int windDirection;
    int code;
    char time[24];
    char status[80]; /* what is going on, or what went wrong */
} Weather;

static Weather gWeather;
static int gCity;

/* The conditions in BODY (JSON) into gWeather, and whether it had them all */
static int ParseConditions(const char *body)
{
    jsmn_parser parser;
    char text[24];
    int count, current, temperature, wind, direction, code, when, i;

    gBody = body;
    jsmn_init(&parser);
    count = jsmn_parse(&parser, body, (unsigned int)strlen(body), gTokens, MAX_TOKENS);
    if (count < 1 || gTokens[0].type != JSMN_OBJECT)
        return 0;
    current = Find(0, "current_weather");
    if (current < 0)
        return 0;
    temperature = Find(current, "temperature");
    wind = Find(current, "windspeed");
    direction = Find(current, "winddirection");
    code = Find(current, "weathercode");
    when = Find(current, "time");
    if (temperature < 0 || wind < 0 || direction < 0 || code < 0 || when < 0)
        return 0;

    Text(temperature, text, sizeof text);
    gWeather.tenthsC = Tenths(text);
    Text(wind, gWeather.wind, sizeof gWeather.wind);
    Text(direction, text, sizeof text);
    gWeather.windDirection = atoi(text);
    Text(code, text, sizeof text);
    gWeather.code = atoi(text);
    Text(when, gWeather.time, sizeof gWeather.time);
    for (i = 0; gWeather.time[i]; i++)
        if (gWeather.time[i] == 'T')
            gWeather.time[i] = ' ';
    return 1;
}

/* --- The window --- */

static WindowPtr gWindow;

static void ShowLine(int y, const char *text)
{
    MoveTo(12, y);
    DrawText(text, 0, (short)strlen(text));
}

/* Tenths as text: 61 is "6.1", and -5 is "-0.5" */
static void FormatTenths(char *to, int tenths)
{
    sprintf(to, "%s%d.%d", tenths < 0 ? "-" : "", abs(tenths) / 10, abs(tenths) % 10);
}

static void DrawContents(void)
{
    char line[96], celsius[16], fahrenheit[16];

    EraseRect(&gWindow->portRect);
    TextFont(kFontIDGeneva);
    TextFace(bold);
    TextSize(14);
    ShowLine(24, kCities[gCity].name);
    TextFace(normal);
    TextSize(12);
    if (gWeather.have) {
        FormatTenths(celsius, gWeather.tenthsC);
        FormatTenths(fahrenheit, gWeather.tenthsC * 9 / 5 + 320);
        sprintf(line, "%s " DEGREE "C  (%s " DEGREE "F)", celsius, fahrenheit);
        ShowLine(50, line);
        ShowLine(68, ConditionName(gWeather.code));
        sprintf(line, "Wind %s km/h from %s (%d" DEGREE ")", gWeather.wind,
            Compass(gWeather.windDirection), gWeather.windDirection);
        ShowLine(86, line);
        sprintf(line, "Local time there: %s", gWeather.time);
        ShowLine(104, line);
    }
    TextFace(italic);
    ShowLine(132, gWeather.status);
    TextFace(normal);
}

static void Redraw(void)
{
    GrafPtr saved;

    GetPort(&saved);
    SetPort(gWindow);
    DrawContents();
    SetPort(saved);
}

static void SetStatus(const char *status)
{
    strncpy(gWeather.status, status, sizeof gWeather.status - 1);
    gWeather.status[sizeof gWeather.status - 1] = 0;
}

/* --- Fetching --- */

static char gReply[4096];
static short gDriver;
static ip_addr gOurAddress, gServer;

static void Failed(const char *what, OSErr err)
{
    char status[80];

    gWeather.have = 0;
    sprintf(status, "%s (error %d)", what, (int)err);
    SetStatus(status);
    printf("WEATHER %s: %s\n", kCities[gCity].name, status);
}

static void Refresh(void)
{
    char request[300];
    const char *body;
    long length;
    OSErr err;

    gWeather.have = 0;
    SetStatus("Fetching...");
    Redraw();
    SetCursor(*GetCursor(watchCursor));

    if (gDriver == 0 && (err = NetOpen(&gDriver, &gOurAddress)) != noErr) {
        gDriver = 0;
        Failed(err == netNoAddress ? "MacTCP has no address" : "No network", err);
    } else if (gServer == 0
        && (err = NetLookup(gDriver, NetParseAddress(WEATHER_DNS_SERVER), HOST, &gServer))
            != noErr) {
        gServer = 0;
        Failed("DNS lookup failed", err);
    } else {
        sprintf(request,
            "GET /v1/forecast?latitude=%s&longitude=%s&current_weather=true&timezone=auto"
            " HTTP/1.0\r\nHost: " HOST "\r\nUser-Agent: Weather/1.0 (classic Mac)\r\n\r\n",
            kCities[gCity].latitude, kCities[gCity].longitude);
        err = NetHttpGet(gDriver, gServer, 80, request, gReply, sizeof gReply - 1, &length);
        gReply[err == noErr ? length : 0] = 0;
        body = strstr(gReply, "\r\n\r\n");
        if (err != noErr) {
            Failed("Request failed", err);
        } else if (strncmp(gReply, "HTTP/1.", 7) != 0 || strncmp(gReply + 8, " 200", 4) != 0
            || body == NULL) {
            Failed("The server said no", netNoAnswer);
        } else if (!ParseConditions(body + 4)) {
            Failed("Couldn't read the reply", netNoAnswer);
        } else {
            gWeather.have = 1;
            SetStatus("Open-Meteo, over MacTCP");
            printf("WEATHER %s: %d.%d C, %s, wind %s km/h from %d, %s\n", kCities[gCity].name,
                gWeather.tenthsC / 10, abs(gWeather.tenthsC) % 10,
                ConditionName(gWeather.code), gWeather.wind, gWeather.windDirection,
                gWeather.time);
        }
    }
    InitCursor();
    Redraw();
}

/* --- Menus and events --- */

enum {
    kAppleMenu = 128,
    kFileMenu,
    kCityMenu,
};
enum { kAbout = 1 };
enum { kRefresh = 1, kQuit = 3 };

static MenuHandle gCityMenu;
static int gDone;

static void ChooseCity(int city)
{
    int i;

    gCity = city;
    for (i = 0; i < CITY_COUNT; i++)
        CheckItem(gCityMenu, i + 1, i == city);
}

static void SetUpMenus(void)
{
    MenuHandle apple = NewMenu(kAppleMenu, "\p\024");
    MenuHandle file = NewMenu(kFileMenu, "\pFile");
    int i;
    Str255 name;

    AppendMenu(apple, "\pAbout Weather...;(-");
    AppendResMenu(apple, 'DRVR');
    InsertMenu(apple, 0);
    AppendMenu(file, "\pRefresh/R;(-;Quit/Q");
    InsertMenu(file, 0);
    gCityMenu = NewMenu(kCityMenu, "\pCity");
    for (i = 0; i < CITY_COUNT; i++) {
        name[0] = (unsigned char)strlen(kCities[i].name);
        memcpy(name + 1, kCities[i].name, name[0]);
        /* A placeholder: AppendMenu would read a name's characters as menu codes */
        AppendMenu(gCityMenu, "\pX");
        SetMenuItemText(gCityMenu, i + 1, name);
    }
    InsertMenu(gCityMenu, 0);
    ChooseCity(0);
    DrawMenuBar();
}

static void HandleMenu(long choice)
{
    int menu = HiWord(choice), item = LoWord(choice);
    Str255 accessory;

    switch (menu) {
    case kAppleMenu:
        if (item == kAbout) {
            SetStatus("Sample app: Open-Meteo, MacTCP, jsmn");
            Redraw();
        } else {
            GetMenuItemText(GetMenuHandle(kAppleMenu), item, accessory);
            OpenDeskAcc(accessory);
        }
        break;
    case kFileMenu:
        if (item == kRefresh)
            Refresh();
        else if (item == kQuit)
            gDone = 1;
        break;
    case kCityMenu:
        ChooseCity(item - 1);
        Refresh();
        break;
    }
    HiliteMenu(0);
}

static void HandleEvent(const EventRecord *event)
{
    WindowPtr window;
    GrafPtr saved;

    switch (event->what) {
    case mouseDown:
        switch (FindWindow(event->where, &window)) {
        case inMenuBar:
            HandleMenu(MenuSelect(event->where));
            break;
        case inSysWindow:
            SystemClick(event, window);
            break;
        case inDrag:
            DragWindow(window, event->where, &qd.screenBits.bounds);
            break;
        case inGoAway:
            if (TrackGoAway(window, event->where))
                gDone = 1;
            break;
        case inContent:
            if (window != FrontWindow())
                SelectWindow(window);
            break;
        }
        break;
    case keyDown:
    case autoKey:
        if (event->modifiers & cmdKey)
            HandleMenu(MenuKey((char)(event->message & charCodeMask)));
        break;
    case updateEvt:
        window = (WindowPtr)event->message;
        GetPort(&saved);
        SetPort(window);
        BeginUpdate(window);
        DrawContents();
        EndUpdate(window);
        SetPort(saved);
        break;
    case activateEvt:
        break;
    }
}

int main(void)
{
    Rect bounds = { 60, 40, 220, 360 };
    EventRecord event;
    int first = 1;

    SerialStdioInit();
    InitGraf(&qd.thePort);
    InitFonts();
    InitWindows();
    InitMenus();
    TEInit();
    InitDialogs(NULL);
    InitCursor();

    SetUpMenus();
    gWindow = NewWindow(NULL, &bounds, "\pWeather", true, documentProc, (WindowPtr)-1, true, 0);
    SetPort(gWindow);
    SetStatus("Starting...");

    while (!gDone) {
        if (WaitNextEvent(everyEvent, &event, 30, NULL))
            HandleEvent(&event);
        else if (first) {
            /* The window is up and drawn: fetch the first city */
            first = 0;
            Refresh();
        }
    }
    printf("WEATHER done\n");
    return 0;
}
