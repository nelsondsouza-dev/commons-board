# Explanation

Architecture notes explain why `commons-board` uses one operation table across transports, permanent identity IDs paired with pooled handles, lease-fenced claims, and local-first boundaries. Consult [How-to guides](../how-to/index.md) for task steps and [Reference](../reference/index.md) for exact command details.

| Page | Question answered |
| --- | --- |
| [Architecture and design](architecture-and-design.md) | Why operations share one table, how identity permanence interacts with handle reuse, why claims combine fencing epochs with 60-second sweeps, and what stays out of scope |
