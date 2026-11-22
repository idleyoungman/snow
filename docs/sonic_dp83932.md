# National Semiconductor SONIC (DP83932) — reference notes for the Quadra 800 Ethernet

Status: **reference only** — Snow does not model the SONIC yet. These notes are the
implementation spec assembled from the datasheets plus the Apple documentation and the
Quadra 700 logic-board schematic. Nothing here has been verified against running ROM code
except the address map (which comes from the Apple Developer Note).

## 1. Which SONIC is in the Quadra 800?

Apple's own documents call the chip **SONIC** (Developer Note *Centris 610, Centris 650, and
Quadra 800 Computers*, and TIL article 11352), which is National Semiconductor's family:

| Part | Family | Host/DMA bus | Media | Package | Silicon Revision reg (offset 28h) |
|---|---|---|---|---|---|
| **DP83932C‑20/25/33** | SONIC | 32‑bit address + data, width selectable via `DCR.DW` | internal ENDEC, external via `EXT` | 132 PQFP | `06h` ("The value of the DP83932CVF revision register is 6h") |
| **DP83934CVUL‑20/25** | SONIC‑T | same | internal ENDEC + 10BASE‑T TPI, `AUI/TP` strap | 160 PQFP | `0101h` |
| DP83916 | SONIC‑16 | 23‑bit addr / 16‑bit data | internal ENDEC | 132 PQFP | "begins at 0000h" |

The three share the register model of §3 below, so the model is the same whichever Apple
used — only `28h`, the TPI module, and the media path differ.

Evidence gathered so far, and its limits:

- **Not the SONIC‑16**: the SONIC is an *alternate master on the System bus* which "drives
  the System bus snoop control bits (SC1 and SC0) directly" (TIL11352); a 23‑bit/16‑bit DMA
  engine cannot reach a 136 MB Quadra 800, and the snoop-control requirement is a system-bus
  one. Also `C20M` (20 MHz) is on the SONIC sheet, matching the ‑20 ordering.
- **DP83932 vs DP83934 is unresolved.** Both have an internal ENDEC, so an AUI‑15‑only port
  (the Q800's only Ethernet connector, per the *Quadra 800/WS 80 Service Source*) is
  consistent with either — SONIC drives the AUI transformer through its ENDEC, SONIC‑T does
  it with `AUI/TP` tied to VCC. The logic-board sheet shows a single SONIC IC and a
  transformer, which discriminates nothing.
- **Decide it empirically.** The Q800 ROM probes the chip, and `28h` is part-specific
  (`06h` vs `0101h`): trace a read of the register region during boot with Snow's existing
  unmapped-access warning, and see which value the driver accepts. A board inspection works
  too: 132‑pin PQFP is SONIC, 160‑pin PQFP is SONIC‑T.

Do not model the TPI module, link test or 10BASE‑T polarities — the Q800 exposes no
twisted-pair port.

## 2. Integration in the Quadra 800

Address map (Developer Note, "Addresses of I/O devices"; matches Snow's existing decode in
`core/src/mac/quadra/q800_bus.rs`, which currently leaves both regions unimplemented):

```
$5000_8000 – $5000_A000   Ethernet PROM      (not modelled)
$5000_A000 – $5000_C000   Ethernet (SONIC)   (not modelled)
$5000_C000 – $5000_D000   SCC
$5001_4000                Sound (IOSB)
$5002_8000 – $5002_A000   Kiwi (NuBus bridge)
```

Both SONIC regions are 8 KB wide for 64 16‑bit registers, so expect heavy over-decode:
start with `reg = (addr >> 1) & 0x3F` and confirm against a ROM trace.

Bus behaviour, from TIL11352 (this is the part that is easy to get wrong):

- The SONIC is a **bus master on the System bus**. It drives the 68040 snoop control bits
  **SC1/SC0 directly**; IOSB drives the TT control lines. The snoop setting comes from a
  register inside the SONIC and "should be initially configured not to snoop". Cache
  coherence for DMA therefore depends on how those two bits are modelled — start
  non-snooping.
- **Byte steering and dynamic bus sizing are done by IOSB**, not by the 68040 and not by the
  SONIC: 68040 `access.B`/`access.W` to 8/16‑bit ports, and longword accesses to narrow
  ports, are split by IOSB with the right `DSACK` pattern.
- IOSB does **not** support true bursts to the I/O bus; a system-bus master bursting to an
  I/O slave gets a "68040 fake burst". IOSB itself never initiates burst cycles.
- The SONIC is strapped for **Motorola bus mode (`BMODE = 1`)**: `ECS/AS/DS`, `SRW`,
  `DSACK0/1`, `STERM`, `BR/BG/BGACK`, `INT`, programmed wait states (`DCR.WC0/1`),
  synchronous/asynchronous master mode (`DCR.SBUS`).

Media path: the Q800's port is **AUI‑15**, so the emulator needs no PHY. A model can treat
transmit as "accepted, always succeeds", with collision and carrier-sense inputs held idle —
see §5 for what to fake.

Net names on the Quadra 700 logic board (DN 050‑8020, sheet 30 "SONIC Ethernet", sheet 29
transceiver/connector; **OCR'd from the scan, so treat spelling as approximate**):

| Net | Meaning |
|---|---|
| `ENET_SEL*` | chip select (IOSB decode on the 800; RELAYER on the 700) |
| `BG*_ENET` | DMA bus request/grant pair to the arbiter |
| `ENET_IRQ*` | interrupt, into the interrupt PAL → 68k autovector level (level still unknown: the PAL fuse map is not in the sheet set) |
| `SONIC_USR1` | user output — see `DCR.PO0/PO1`, `EXBUS`/`EXUSR[3:0]` below |
| `C20M` | 20 MHz clock |
| `EXT` | external ENDEC select strap |
| `ENET_PWRUP`, `ENETCONN`, `ENET_TST1/2` | board straps / test nets |

## 3. Register map

Register space is selected by `ENET_SEL*` with `RA[5:0]`; registers are 16‑bit. Offsets
below are `RA` values (DP83932 datasheet, Tables 4‑1 "User Registers" and 4‑2 "Internal Use
Registers"). The map is identical on the DP83934 (SONIC‑T) apart from the TPI extras.

```
 00 CR    command                    01 DCR   data configuration (reset mode only)
 02 RCR   receive control            03 TCR   transmit control
 04 IMR   interrupt mask             05 ISR   interrupt status
 06 UTDA  upper transmit desc addr   07 CTDA  current transmit desc addr
 08 TPS   transmit packet size       09 TFC   transmit fragment count
 0A TSA0  transmit start addr 0      0B TSA1  transmit start addr 1
 0C TFS   transmit fragment size     20 TTDA  temporary transmit desc addr
 2F MDT   max deferral timer (R)
 0D URDA  upper receive desc addr    0E CRDA  current receive desc addr
 13 EOBC  end-of-buffer word count   14 URRA  upper receive resource addr
 15 RSA   resource start addr        16 REA   resource end addr
 17 RRP   resource read pointer      18 RWP   resource write pointer
 21 CEP   CAM entry pointer          22 CAP2  CAM address port 2
 23 CAP1  CAM address port 1         24 CAP0  CAM address port 0
 25 CE    CAM enable                 26 CDP   CAM descriptor pointer
 27 CDC   CAM descriptor count       28 SR    silicon revision (R)
 29 WT0   watchdog timer 0           2A WT1   watchdog timer 1
 2B RSC   receive sequence counter
 2C CRCT CRC error tally              2D FAET  frame-align-error tally
 2E MPT   missed-packet tally        3F DCR2  data configuration 2
```

Notes that matter:

- `DCR` "must only be accessed when the SONIC is in reset mode (i.e. the `RST` bit is set in
  the Command register)"; it is the first thing a driver programs.
- Some internal registers are only readable while `RST = 1` (Note 1 of the table) —
  returning garbage outside reset is a documented feature.
- `EXUSR[3:0]` values live in `DCR2` bits 15‑12, but only apply when `EXBUS` is set.

## 4. Bit fields

**CR — command (00h)**, bits 15‑10 must be 0:

```
 9 LCAM  load CAM                 8 RRRA  read RRA
 7 RST   software reset           6 (0)
 5 ST    start timer              4 STP   stop timer (powers up 1)
 3 RXEN  receiver enable          2 RXDIS receiver disable
 1 TXP   transmit packet(s)       0 HTX   halt transmission
```
- `RST` resets all state machines, disables the CRC generator and halts (but does not clear)
  the tally counters; the chip is only operational once `RST` is back to 0. A hardware reset
  sets it.
- `RXEN`/`RXDIS`: if set mid-packet, both stay set until the network goes idle / the packet
  finishes.
- `TXP` self-clears on EOL, on `HTX`, or on a transmit abort (`TCR.EXC/EXD/FU/BCM`).
- `LCAM` and `TXP` must never be set together, and `LCAM` and `TXP` lock the chip up —
  worth reproducing as a documented lockup or just a warning.

**DCR — data configuration (01h)**, all r/w; `EXBUS` and `LBR` are cleared by hardware
reset, everything else survives a software reset:

```
15 EXBUS  extended bus mode        14 (0)               13 LBR   latched bus retry
12 PO1    programmable output 1    11 PO0               10 SBUS  synchronous bus mode
 9 USR1   user pin                 8 USR0               7 WC1  \ wait-state control
 6 WC0   /                          5 DW   data width (32/16-bit memory)
 4 BMS    block mode select for DMA 3 RFT1 \ receive FIFO threshold
 2 RFT0  /                            1 TFT1 \ transmit FIFO threshold
 0 TFT0  /
```
- `EXBUS` = 1 turns `TXD/LBK/RXC/RXD` into `EXUSR[3:0]` outputs (tri-state until the chip
  becomes a bus master) and turns `TXC` into **`STERM`** for Motorola-style synchronous
  termination. This is almost certainly what Apple's `SONIC_USR1` net is driven by.
- `PO0/PO1` drive `USR0/USR1` while the chip holds the bus (`HLDA`/`BGACK`).
- `WC0/1` are **programmed wait states** for the chip's own bus cycles; `BMS` selects block
  (burst) DMA and the size of a DMA burst equals the transmit FIFO threshold.

**IMR — interrupt mask (04h)** — write 1 to enable; all cleared by hardware reset:

```
15 (0)  14 BREN  13 HBLEN  12 LCDEN  11 PINTEN  10 PRXEN   9 PTXEN   8 TXEREN
 7 TCEN  6 RDEEN  5 RBEEN  4 RBAEEN  3 CRCEN    2 FAEEN    1 MPEN    0 RFOEN
```
Bus retry occurred, heartbeat lost, load‑CAM done, programmable interrupt, packet received,
packet transmitted OK, transmit error, timer complete, receive descriptors, receive buffers
exhausted, receive buffer area exceeded, and the three tally warnings, receive FIFO overrun.

**ISR — interrupt status (05h)** — a bit is **cleared by writing 1** to it (writing 0 has no
effect); cleared by hardware reset, unaffected by software reset:

```
15 (0)  14 BR   13 HBL   12 LCD   11 PINT   10 PKTRX  9 TXDN   8 TXER
 7 TC    6 RDE  5 RBE    4 RBAE   3 CRC     2 FAE    1 MP     0 RFO
```

## 5. DMA and buffer model

- Receive uses three areas: **RRA** (resource list, linked), **RDA** (receive descriptor
  area, linked) and the **RBA** (buffer area). Transmit uses the **TDA** (linked list of
  transmit descriptors, each with fragments `TSA/TFS/TFC`). `CR.RRRA` pulls the next RRA
  descriptor and is "generally only issued during initialization".
- Descriptors carry a 15‑bit pointer to the next descriptor plus status/config fields; the
  word count is 32‑bit. Packets are DMA'd straight into system memory — **no intermediate
  packet copy** — and may span non-contiguous fragments on arbitrary byte boundaries.
- Receive status is posted into the RDA entry (the SONIC writes the `RCR` value into the
  status field); transmit status is posted into the TDA entry.
- `DCR.DW` selects 16‑ vs 32‑bit memory access width; `DCR.BMS` + FIFO thresholds set how
  many words go out per DMA burst.

Minimum viable model for Snow: CR/DCR/RCR/TCR/IMR/ISR, the descriptor-address registers
(UTDA/CTDA/TPS/TFC/TSA0/1/TFS/TTDA), the receive ring (URDA/CRDA/EOBC/URRA/RSA/REA/RRP/RWP),
CAM (CEP/CAP0‑2/CE/CDP/CDC), `28h` revision, and one `PKTRX` + `TXDN` interrupt path. A
reasonable v1 is: transmit accepted and reported OK, receive only from a scripted/test
hook, tallies as read-only zero, TPI/loopback/watchdog absent or stubbed.

## 6. Open questions to settle with a ROM trace

1. `28h` → which part (06h SONIC / 0101h SONIC‑T), and does the ROM check it at all?
2. Which `SR` bits/`IMR` bits are actually enabled, and hence which interrupt level the
   Ethernet line sits at (the PAL fuse map is missing).
3. `DCR` values the ROM writes: `DW` (bus width), `SBUS`, `WC0/1`, `BMS`, `EXBUS`, `PO0/PO1`.
4. Is the Ethernet PROM at `$5000_8000` a serial EEPROM holding the MAC address, or
   something else, and how does the ROM read it?
5. Register stride in the 8 KB window (the `>> 1` hypothesis above).

## 7. Sources

Datasheets in the repository root: `DP83932C-20.PDF` (Jul 1995, 98 pp — the primary),
`DP83934.PDF` (SONIC‑T, SNLS088A, Jul 1995), `DP83916.PDF` (SONIC‑16, Nov 1995 preliminary).

Apple: Developer Note *Macintosh Centris 610, Centris 650, and Macintosh Quadra 800 Computers*
(1993) — `macintosh_quadra800_centris610_650.pdf`, for the I/O map, block diagram and clocks;
TIL article 11352 *Centris 610 & 650, Quadra 800: Custom ICs (7/94)* — `TIL11352 ... .pdf`,
for IOSB/djMEMC/Kiwi behaviour, snoop/TT, watchdogs and the sound controller;
*Macintosh Quadra 800/Workgroup Server 80 Service Source* — `quadra_800.ws_80.pdf`, for the
AUI‑15 connector and the machine specs; Quadra 700 logic board, **DN 050‑8020**
(`quadra_700_dn050-8020.pdf`), sheets 29/30 for the SONIC hook-up, sheet 20 (RELAYER arbiter,
system timeout, chip selects), sheet 22 (interrupt PAL).

Driver code worth reading against this map: NetBSD `sys/dev/ic/sn.c` + `snreg.h` and the
mac68k `obio`/`nubus` glue (`sn(4)` = "National Semiconductor DP83932 (SONIC)"), and Linux
`drivers/net/ethernet/natsemi/macsonic.{c,h}` ("onboard Ethernet in many Quadras as well as
some LC‑PDS, a few NuBus"). Cross-check against the `pappadf/granny-smith` emulator's
`src/core/peripherals/sonic.c`.
