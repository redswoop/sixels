```mermaid
sequenceDiagram
    participant C as Client
    participant A as API
    participant B as Bank
    C->>A: order, key=42
    A->>B: charge
    B--xA: timeout
    C->>A: order, key=42
    Note over A: same key, same order
    A-->>C: one receipt
```

```mermaid
stateDiagram-v2
    [*] --> Pending
    Pending --> Paid: charged
    Pending --> Failed: declined
    Paid --> Refunded
    Refunded --> [*]
```

```mermaid
gantt
    title Migration
    dateFormat YYYY-MM-DD
    axisFormat %d
    section Data
    Backfill        :a, 2027-01-04, 6d
    Dual write      :b, after a, 5d
    section Cutover
    Switch reads    :c, after b, 2d
    Party           :after c, 1d
```
