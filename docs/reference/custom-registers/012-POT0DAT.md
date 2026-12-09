# POT0DAT
Offset: $012
Access: read
Chipset: OCS/ECS/AGA

Reads controller port 1's analogue measurement counters.

## Bitfields

- Bits 15-8: Y counter.
- Bits 7-0: X counter.

POTGO.START resets the counters and begins a measurement. After discharge, each input counter advances on horizontal sync until its pin reaches the charge threshold.

A controller switch grounding a pin configured as an output can clock its counter without START. For a pin configured as output-high, releasing the switch latches the current count.
