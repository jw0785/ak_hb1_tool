## reproduction

tested on 1.0.0 firmware

## limitation

- only 1 control connection at a time, close phone apps before using this util on pc.
- battery settling when unplug with `--charging off` will give initial inaccurate battery reading and time estimation
- minor drift from profiled battery discharge curve could happen as battery ages

## preview

```
┌─────────────────┬───────────────────────────────────────┐
│ Property        │ Value                                 │
├─────────────────┼───────────────────────────────────────┤
│ Model           │ HB1                                   │
│ Firmware        │ 01.00                                 │
│ Codec           │ LDAC                                  │
│ Signal          │ -46 dBm                               │
│ Input Priority  │ USB                                   │
│ USB Audio Class │ UAC 2.0                               │
│ Volume          │ 16/50                                 │
│ Battery         │                                       │
│ ├─ Percentage   │ 50%                                   │
│ ├─ Voltage      │ 3749 mV                               │
│ └─ Time         │ Empty in 2 hr, 38 min (measuring 0/4) │
│ Charging Mode   │ Off                                   │
│ Car Mode        │ Off                                   │
│ Auto Power Off  │ Off                                   │
│ DAC Filter      │ Linear Phase Fast Roll Off            │
└─────────────────┴───────────────────────────────────────┘
```

## suggestion

try to adjust the codec and volume level to ideal value,
then run with `--live` from fully charged to fully drained to establish a battery profile,
which enables immidiate *estimated remaining battery life* without live profiling

profiles can be migrated from `$env:appdata` to other machines