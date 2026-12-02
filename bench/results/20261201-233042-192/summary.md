# Results

```
date:         2026-12-01T15:30:42Z
monet:        01a0398 (with uncommitted changes)
axum:         8d60d69e
actix-web:    91254d42
rustc:        rustc 1.95.0 (59807616e 2026-04-14)
profile:      release, lto = fat, codegen-units = 1
os:           Darwin 27.0.0 arm64
cpu:          Apple M2 Max, 12 cores
wrk:          wrk 4.2.0 [kqueue] Copyright (C) 2012 Will Glozer
settings:     WORKERS=4 THREADS=4 CONNECTIONS=256 DURATION=3s WARMUP=1s ROUNDS=1
pinning:      server none, wrk none
address:      127.0.0.1:39720
```

## plaintext (/plaintext)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 143209 | 100% | 1740 us | 2190 us | 0 |
| monet-tokio | 132651 | 93% | 1880 us | 2620 us | 0 |
| monet-compio | 139448 | 97% | 1800 us | 2240 us | 0 |
| axum | 142514 | 100% | 1750 us | 2150 us | 0 |
| actix | 130306 | 91% | 1900 us | 2680 us | 0 |

## json (/json)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 144386 | 100% | 1730 us | 2160 us | 0 |
| monet-tokio | 129950 | 90% | 1890 us | 2650 us | 0 |
| monet-compio | 141438 | 98% | 1780 us | 2100 us | 0 |
| axum | 137715 | 95% | 1780 us | 3010 us | 0 |
| actix | 129284 | 90% | 1900 us | 2660 us | 0 |

## path (/users/42)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 144646 | 100% | 1730 us | 2160 us | 0 |
| monet-tokio | 130868 | 90% | 1880 us | 2630 us | 0 |
| monet-compio | 140259 | 97% | 1790 us | 2140 us | 0 |
| axum | 139564 | 96% | 1790 us | 2200 us | 0 |
| actix | 126592 | 88% | 1930 us | 2790 us | 0 |

## echo (/echo)

| server | req/s | vs hyper | p50 | p99 | errors |
|---|---:|---:|---:|---:|---:|
| hyper | 138535 | 100% | 1810 us | 2200 us | 0 |
| monet-tokio | 129356 | 93% | 1920 us | 2600 us | 0 |
| monet-compio | 139618 | 101% | 1810 us | 2180 us | 0 |
| axum | 137786 | 99% | 1820 us | 2350 us | 0 |
| actix | 126647 | 91% | 1960 us | 2670 us | 0 |

wrk keeps a fixed number of connections busy, so under overload its latencies leave out
the time requests wait to be sent. For latency at a fixed request rate, use wrk2 or oha.
