# Laylark 0.2 Open-PDK Reference Workspaces (SKY130 & GF180MCU)

Portable CMOS and analog layout modules written against `@abstract` `BaseTech` interfaces (`OpenCmos`, `HasRes`, `HasHv`, `HasMim`) and implemented independently on two open-source foundry process development kits:

- **`common/`**: Process-independent interfaces (`opdk_cmos`) and portable parameterized generators (`opdk_core`, `opdk_res`, `opdk_hv`, `opdk_ota`, `opdk_ota2`, `opdk_showcase`).
- **`sky130/`**: Open-source SKY130 (130 nm) implementation, layer styles, and provenance/license notices (`sky130/ORIGIN.md`, `sky130/LICENSE`).
- **`gf180mcu/`**: Open-source GF180MCU (180 nm) implementation, layer styles, and provenance/license notices (`gf180mcu/ORIGIN.md`, `gf180mcu/LICENSE`).

Each shared circuit module (including the netlist-driven `OTA2` two-stage Miller operational amplifier) builds and satisfies full-depth (`--check-level full`) design-intent assertions on both SKY130 and GF180MCU without changing a single line of circuit layout code.
