# seedypod sensors

A standalone water-quality monitor for hydroponic tanks: Atlas Scientific EZO
pH and conductivity circuits on a Raspberry Pi, with its own display, local
page and history. It works on its own, and it can post its readings to
[seedypod](https://github.com/seedypod/core) or to anything else that accepts
them.

**Status:** design. There's no software yet; the decisions are in
[docs/adr](docs/adr/index.md).

## Hardware

A Raspberry Pi 3 B+ with Atlas's i3 InterLink shield, which carries up to three
electrically isolated EZO circuits:

- EZO-pH with a Lab Grade pH probe (ENV-40-pH)
- EZO-EC with a K 1.0 conductivity probe (ENV-40-EC-K1.0)
- a free slot for an EZO-RTD water-temperature probe later

The full parts list, with prices and calibration supplies, is in
[docs/hardware/bom.md](docs/hardware/bom.md).

## How it relates to seedypod

seedypod's core doesn't drive this box. The box reads and calibrates its own
probes, and seedypod takes its readings through a documented ingest endpoint
([core ADR 0033](https://github.com/seedypod/core/blob/dev/docs/adr/0033-external-readings.md)).
Anything that speaks that endpoint can feed seedypod the same way.

## Docs

`docs/` and `knowledge/` are [OKF v0.2](knowledge/references/okf.md) bundles,
the same profile as seedypod/core. Validate them before committing:

```sh
pip install pyyaml
python scripts/validate_knowledge.py
```

## License

[AGPL-3.0](LICENSE), like the rest of seedypod ([ADR 0002](docs/adr/0002-license.md)).
