# Results

```
date:         2026-12-01T15:41:46Z
monet:        01a0398 (with uncommitted changes)
axum:         8d60d69e
actix-web:    91254d42
rustc:        rustc 1.95.0 (59807616e 2026-04-14)
profile:      release, lto = fat, codegen-units = 1
os:           Darwin 27.0.0 arm64
cpu:          Apple M2 Max, 12 cores
wrk:          wrk 4.2.0 [kqueue] Copyright (C) 2012 Will Glozer
settings:     WORKERS=4 THREADS=4 CONNECTIONS=256 DURATION=15s WARMUP=5s ROUNDS=3
pinning:      server none, wrk none
address:      127.0.0.1:39720
```

## plaintext (/plaintext)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 139974 | 100% | 1690 us | 2290 us | 39656 |
| monet-tokio | 133792 | 96% | 1670 us | 95930 us | 63471 |
| monet-compio | 139351 | 100% | 1700 us | 140090 us | 92765 |
| axum | 139212 | 99% | 1640 us | 485120 us | 165774 |
| actix | 134000 | 96% | 1620 us | 3080 us | 69278 |

## json (/json)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 143494 | 100% | 1680 us | 2160 us | 40125 |
| monet-tokio | 131574 | 92% | 1690 us | 103210 us | 67909 |
| monet-compio | 139407 | 97% | 1700 us | 138580 us | 63937 |
| axum | 140548 | 98% | 1640 us | 297150 us | 124251 |
| actix | 127013 | 89% | 1770 us | 2110 us | 19149 |

## path (/users/42)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 143034 | 100% | 1680 us | 2150 us | 40143 |
| monet-tokio | 137212 | 96% | 1660 us | 2360 us | 6765 |
| monet-compio | 143332 | 100% | 1700 us | 2000 us | 31461 |
| axum | 143336 | 100% | 1650 us | 13210 us | 63161 |
| actix | 127062 | 89% | 1770 us | 2370 us | 64272 |

## echo (/echo)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 138372 | 100% | 1740 us | 2200 us | 38525 |
| monet-tokio | 132978 | 96% | 1710 us | 2410 us | 22542 |
| monet-compio | 141596 | 102% | 1720 us | 2020 us | 9118 |
| axum | 136388 | 99% | 1700 us | 487630 us | 115786 |
| actix | 126591 | 91% | 1810 us | 2250 us | 19229 |

wrk keeps a fixed number of connections busy, so under overload its latencies leave out
the time requests wait to be sent. For latency at a fixed request rate, use wrk2 or oha.
