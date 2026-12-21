# Optional shared renderer status

Run one coordinator per local IPv4 renderer under the same account as the clients. Use a new socket path inside a directory owned by that account with mode 0700. Use a service manager to remove any stale socket after a crash. Do not share the directory. Responses can contain sensitive metadata.

```sh
python3 status_coordinator.py "$RENDERER" "$XDG_RUNTIME_DIR/bridge-status.sock"
```

Set `DSP_STATUS_SOCKET` to that socket path in participating Rust DSPBridge and compatible Frame processes. Leave it unset for normal operation. Unset and restart participating clients to roll back. Clients fall back to their normal renderer on coordinator failures.

Only standard instance-zero GetTransportInfo and GetPositionInfo calls are eligible. The coordinator accepts target and action names over a Unix socket, constructs its own read, and shares a successful raw response for up to 50 ms from dispatch. Rust applies its existing per-controller URI visibility rules afterward. Other AVTransport posts clear both snapshots before and after forwarding directly. The coordinator never forwards writes. External controller changes and natural transitions may take up to the sharing interval to appear. Prepared seek internals still use the renderer directly.

The service prints cumulative upstream reads, hits, clears and errors once a minute. Compare repeated reads against the same renderer without sharing. Include coordinator CPU and fallback traffic. Independent, staggered or direct requests may see no savings. The optional hop adds local overhead and a failed read can cause an extra request.
