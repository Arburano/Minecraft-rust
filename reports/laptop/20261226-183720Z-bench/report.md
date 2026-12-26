# Test mode: fly-default

The stage 1 exit route (T1-15): a 1000-block square flown 12 blocks above the ground at about 5.5 blocks/s, at 16 chunks.

- Route: fly, speed set 5.5 blocks/s (5.7 blocks/s measured), 1705 blocks covered
- Seed 12345, warm-up 30 s, measured 298 s of 300 s
- GPU: NVIDIA GeForce GTX 1660 Ti (Dx12), path PullingIndexed, vsync
- Settings: High (16 chunks), far view off, smooth lighting true, ambient occlusion true, screen-space AO Off

| Number | Value | Target |
| --- | --- | --- |
| Frames | 17781 | |
| Average FPS | 59.6 | 60 |
| 1 % low FPS | 48.5 | ≥ 45 |
| Frame time p50 / p95 / p99 | 16.73 / 16.83 / 16.99 ms | |
| Longest frame | 236.71 ms | |
| Frames over 33 ms | 4 | 0 |
| GPU frame time p50 / p95 / longest | 3.91 / 4.90 / 15.22 ms (8888 frames measured) | |
| Process memory peak / average | 1024 / 751 MiB | ≤ 1536 MiB |

## Frame time

![frame time](chart.svg)

## Screenshots

**5 s**

![5 s](shot-0005s.png)

**after a 237 ms frame at 5.3 s**

![after a 237 ms frame at 5.3 s](spike-01.png)

**after a 237 ms frame at 5.5 s**

![after a 237 ms frame at 5.5 s](spike-02.png)

**after a 237 ms frame at 5.7 s**

![after a 237 ms frame at 5.7 s](spike-03.png)

**after a 237 ms frame at 5.9 s**

![after a 237 ms frame at 5.9 s](spike-04.png)

**after a 237 ms frame at 6.1 s**

![after a 237 ms frame at 6.1 s](spike-05.png)

**after a 237 ms frame at 6.3 s**

![after a 237 ms frame at 6.3 s](spike-06.png)

**after a 237 ms frame at 6.5 s**

![after a 237 ms frame at 6.5 s](spike-07.png)

**after a 237 ms frame at 6.8 s**

![after a 237 ms frame at 6.8 s](spike-08.png)

**150 s**

![150 s](shot-0150s.png)

**295 s**

![295 s](shot-0295s.png)

## Spikes

```text
spikes attributed: 4
spike causes (longest phase): outside 4 (avg 162.1 ms);
mean phase over spikes, ms: generation 0.47; saved_reads 0.01; relight 0.00; saves 0.00; autosave 0.00; ticks 0.04; ui 0.18; upload_batches 2.06; upload_light 0.00; prepare 0.70; acquire 0.05; encode 0.49; submit 0.98; present 0.84; outside 156.28;
```

Files: `frames.csv` (every frame), `spikes.csv` (where each slow frame's time went).
