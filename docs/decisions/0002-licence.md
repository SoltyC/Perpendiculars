# ADR 0002: Licence

- Status: Accepted
- Date: 2026-12-09

## Context

Perpendiculars is free and open source. It will ship alongside third-party
components under other licences: QEMU (GPLv2, separate executable), EDK2
(BSD-2-Clause-Patent), swtpm and libtpms (BSD), virtio-win drivers (BSD /
GPLv2 per driver), WinFsp (GPLv3 with an exception for open-source software).

## Decision

All Perpendiculars code (host app, engines, guest tools, tools, docs) is
licensed under the **Apache License 2.0**. Source files carry
`SPDX-License-Identifier: Apache-2.0`.

## Consequences

- Permissive for users and contributors, with an explicit patent grant.
- Third-party components keep their own licences and are listed in
  `THIRD_PARTY_NOTICES`. GPL components run as separate programs or drivers;
  we publish the exact source of every GPL component we ship.
- WinFsp's open-source exception applies because Apache-2.0 is OSI-approved.
