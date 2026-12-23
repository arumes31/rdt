# RDT documentation

- [Deployment guide](guide.md) covers share preparation, boot media, device rules and simulation.
- [Target checks and wizard](target.md) covers disk selection, hardware compatibility and required apps.
- [Deployment runtime](runtime.md) covers network, updates, application retries and simulated restarts.
- [Share writes and offline media](share.md) covers recovery and resuming interrupted copies.
- [Passwords, keys and retired PCs](identity.md) covers passwords on request, BitLocker recovery keys, offline domain join,
  built-in apps, the compliance check and the secure wipe.
- [Other sites](sites.md) covers rdt-anywhere, the agent that boots and deploys PCs at a branch office.
- [Browser and HTTP API](04-WEB-UI.md) covers authorization, endpoints and logging.
- [Local MCP setup](guide.md#mcp-server) connects a client over standard input and output.
- [Security policy](../SECURITY.md) explains access boundaries and private reporting.

RDT supplies its own engine. You supply licensed OS images, tools, drivers,
distribution templates and packages. RDT does not grant redistribution rights
to those inputs. Platform-specific protocol names, paths and component names
in the source exist for compatibility. This project is independent.
