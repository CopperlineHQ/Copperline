# BLTCDAT
Offset: $070
Access: write
Chipset: OCS/ECS/AGA

Holds the source C word used by the blitter.

## Bitfields

- Bits 15-0: Source data.

When the channel's DMA is disabled, software can supply its data through this latch.

The channel's DMA also loads this register with each word it fetches,
so a blit with the channel disabled that follows a blit with it enabled
uses the last fetched C word unless software writes a new value.
