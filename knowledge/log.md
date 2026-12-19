# Knowledge update log

## 2026-12-19

- **Update**: the bundle's title and the link in [EC calibration protocol](calibration/ec.md) follow the repository's new name, `seedypod/sensorpod`.

## 2026-12-18

- **Update**: [i3 InterLink and isolation](hardware/i3-interlink.md) no longer says the BOM and ADR 0003 are wrong about the slots: the BOM is corrected, and ADR 0003 carries a 2026-12-18 amendment.
- **Creation**: [pH calibration protocol](calibration/ph.md) and [EC calibration protocol](calibration/ec.md) from Atlas's circuit and probe datasheets (plan item 3.4), with the pH buffers' and the 12,880 µS/cm solution's values by temperature. The 80,000 µS/cm table wasn't found.
- **Creation**: [EZO I²C protocol](hardware/ezo-i2c-protocol.md), the framing, delays and reply formats the daemon relies on: 900 ms for a pH read or calibration point, 600 ms for EC and RTD, 300 ms otherwise; `?CAL` on the EC circuit against `?Cal` on the pH.
- **Creation**: [i3 InterLink and isolation](hardware/i3-interlink.md). The shield has two isolated slots and one non-isolated, not three isolated as the BOM and ADR 0003 say; Atlas states all Pi pins stay available (plan item 1.6, still to be checked on the board).

## 2026-12-17

- **Creation**: Established the OKF v0.2 bundle with the [OKF reference](references/okf.md), pinned to the same revision as seedypod/core.
