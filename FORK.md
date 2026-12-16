# Monofin fork of rs-matter

`main` tracks [project-chip/rs-matter](https://github.com/project-chip/rs-matter) unchanged.
`monofin` is upstream `main` with the branches below merged; the Monofin Matter bridges
(matter-bridge-rs and its consumers) pin a commit of `monofin`.

Each branch is based on upstream `main` and kept upstream-shaped, so it can be offered as
its own pull request:

| Branch | What it adds |
| --- | --- |
| `dynamic-bridged-endpoints` | `SharedDynamicNode`: endpoints added or removed while the node serves, reported to subscribers (live bridged devices) |
| `strict-fabric-storage` | Opt-in `strict-fabric-storage` and `max-group-endpoints-per-fabric-128` in node-core |
| `im-reporting` | Exact changed-attribute tracking, concurrent subscription reporters, a `latency` log target and standalone acks for slow writes and invokes |
| `stack-report-handler` | `MatterStack` passes a `ReportDataHandler` through (`run_eth_with_reports`), for a node that is also a controller |
| `wait-changes-reported` | `ImStats::wait_changes_reported`, so a bridge can send a new endpoint before listing it in PartsList (Apple Home snapshots it then) |
| `delivery-stats` | Observers for per-peer statistics: each reliable message's acknowledgement time and retransmissions (transport `stats`), and each report's change wait with what held it (im `stats`). Based on `im-reporting` |

To move to a newer upstream: update `main`, rebase each branch onto it, and rebuild
`monofin` by merging them again.
