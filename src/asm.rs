//! Minimal Valhall assembler driven by the ISA description.
//!
//! An instruction is one 64-bit word for the subset we need. Fields are
//! packed from the ISA XML: exact fields take their enum value, caller fields
//! take the given number or enum name, and fields with a default use it.

use crate::isa::Isa;
use std::fmt;

#[derive(Clone, Copy, Debug)]
pub enum Value<'a> {
    Num(u64),
    Name(&'a str),
}

#[derive(Debug)]
pub struct AsmError(pub String);

impl fmt::Display for AsmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

pub struct Assembler {
    isa: Isa,
}

impl Assembler {
    pub fn new() -> Self {
        Self { isa: Isa::load() }
    }

    pub fn with_isa(isa: Isa) -> Self {
        Self { isa }
    }

    pub fn isa(&self) -> &Isa {
        &self.isa
    }

    fn field_value(&self, ty: &str, v: &str) -> Option<u64> {
        self.isa.enum_value(ty, v).or_else(|| v.parse().ok())
    }

    /// Encode one instruction. `fields` are (XML field name, value) pairs.
    pub fn encode(
        &self,
        name: &str,
        variant: Option<&str>,
        fields: &[(&str, Value)],
    ) -> Result<u64, AsmError> {
        let def = self.isa.instruction(name, variant).ok_or_else(|| {
            AsmError(format!("unknown instruction {name} {variant:?} for arch"))
        })?;

        let mut word = 0u64;
        for f in &def.fields {
            let val = if let Some(exact) = &f.exact {
                self.field_value(&f.ty, exact)
                    .ok_or_else(|| AsmError(format!("unknown enum {}::{exact}", f.ty)))?
            } else if let Some((_, v)) = fields.iter().find(|(n, _)| *n == f.name) {
                match v {
                    Value::Num(n) => *n,
                    Value::Name(s) => self.field_value(&f.ty, s).ok_or_else(|| {
                        AsmError(format!("unknown enum {}::{s}", f.ty))
                    })?,
                }
            } else if let Some(d) = &f.default {
                self.field_value(&f.ty, d)
                    .ok_or_else(|| AsmError(format!("unknown enum {}::{d}", f.ty)))?
            } else {
                return Err(AsmError(format!(
                    "missing field {} on {name}{}",
                    f.name,
                    variant.map(|v| format!("/{v}")).unwrap_or_default()
                )));
            };

            if f.width < 64 && val >= (1u64 << f.width) {
                return Err(AsmError(format!(
                    "value {val:#x} does not fit field {} ({} bits)",
                    f.name, f.width
                )));
            }
            word |= val << f.pos;
        }
        Ok(word)
    }
}

impl Assembler {
    /// Identify and decode one instruction word.  Returns the best match
    /// (most exact fields), with its field values.
    pub fn disassemble(
        &self,
        word: u64,
    ) -> Option<(String, Option<String>, Vec<(String, u64)>)> {
        let mut best: Option<(usize, &crate::isa::InstructionDef)> = None;
        for def in &self.isa.instructions {
            if def.since > crate::isa::TARGET_ARCH || crate::isa::TARGET_ARCH > def.until {
                continue;
            }
            let mut exact = 0;
            let mut ok = true;
            for f in &def.fields {
                let Some(want_str) = &f.exact else { continue };
                let Some(want) = self.field_value(&f.ty, want_str) else {
                    ok = false;
                    break;
                };
                let mask = if f.width == 64 { u64::MAX } else { (1u64 << f.width) - 1 };
                if (word >> f.pos) & mask != want {
                    ok = false;
                    break;
                }
                exact += 1;
            }
            if ok && best.map(|(n, _)| exact > n).unwrap_or(true) {
                best = Some((exact, def));
            }
        }
        let (_, def) = best?;
        let fields = def
            .fields
            .iter()
            .map(|f| {
                let mask = if f.width == 64 { u64::MAX } else { (1u64 << f.width) - 1 };
                (f.name.clone(), (word >> f.pos) & mask)
            })
            .collect();
        Some((def.name.clone(), def.variant.clone(), fields))
    }

    /// Decode one instruction word into (field name, value) pairs, using the
    /// same ISA description as the encoder.
    pub fn decode(
        &self,
        name: &str,
        variant: Option<&str>,
        word: u64,
    ) -> Result<Vec<(String, u64)>, AsmError> {
        let def = self.isa.instruction(name, variant).ok_or_else(|| {
            AsmError(format!("unknown instruction {name} {variant:?} for arch"))
        })?;
        let mut out = Vec::new();
        for f in &def.fields {
            let mask = if f.width == 64 { u64::MAX } else { (1u64 << f.width) - 1 };
            out.push((f.name.clone(), (word >> f.pos) & mask));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nop_with_end_flow() {
        let asm = Assembler::new();
        let word = asm
            .encode("NOP", None, &[("flow", Value::Name("end"))])
            .unwrap();
        // From isa-v9-v14.xml for arch 10:
        //   dest_width_m::none = 3 at bit 46
        //   N0_opcode1_t::NOP = 0 at bit 48
        //   instruction_class_t::N0 = 0 at bit 52
        //   fau_page_index = 0 at bit 57
        //   flow_control_m::end = 15 at bit 59
        assert_eq!(word, (3u64 << 46) | (15u64 << 59));
    }

    #[test]
    fn iadd_imm_i32_field_placement() {
        let asm = Assembler::new();
        let word = asm
            .encode(
                "IADD_IMM",
                Some("i32"),
                &[
                    ("src0", Value::Num(0)),
                    ("dest_register_index", Value::Num(1)),
                    ("imm1w", Value::Num(0x3f80_0000)),
                    ("dest_width", Value::Name("none")),
                    ("flow", Value::Name("none")),
                    ("fau_page_index", Value::Num(0)),
                ],
            )
            .unwrap();
        // Field placement from the XML: imm1w at bit 8 (32 bits),
        // dest_register_index at bit 40 (6 bits), flow at bit 59.
        assert_eq!((word >> 8) & 0xffff_ffff, 0x3f80_0000);
        assert_eq!((word >> 40) & 0x3f, 1);
        assert_eq!((word >> 59) & 0xf, 0);
    }

    #[test]
    fn decode_nop_end_round_trips() {
        let asm = Assembler::new();
        let word = asm
            .encode("NOP", None, &[("flow", Value::Name("end"))])
            .unwrap();
        let fields = asm.decode("NOP", None, word).unwrap();
        let flow = fields.iter().find(|(n, _)| n == "flow").unwrap().1;
        // flow_control_m::end
        assert_eq!(flow, 15);
        let dest_width = fields.iter().find(|(n, _)| n == "dest_width").unwrap().1;
        assert_eq!(dest_width, 3); // dest_width_m::none
    }

    #[test]
    fn disassemble_nop_end() {
        let asm = Assembler::new();
        let word = asm
            .encode("NOP", None, &[("flow", Value::Name("end"))])
            .unwrap();
        let (name, _, fields) = asm.disassemble(word).unwrap();
        assert_eq!(name, "NOP");
        assert_eq!(fields.iter().find(|(n, _)| n == "flow").unwrap().1, 15);
    }

    #[test]
    fn encode_reference_position_store() {
        // Reference VS final store, decoded from the sway dump:
        //   78614608b9000040
        // STORE/i128 src0=64 access=1 memory_width=7 message_slot_index=2
        //   sr_count=4 staging_register_index=6 staging_register_control_32=1
        //   opcode1=1 instruction_class=6 flow=end
        let asm = Assembler::new();
        let word = asm
            .encode(
                "STORE",
                Some("i128"),
                &[
                    ("src0", Value::Num(64)),
                    ("access", Value::Num(1)),
                    ("memory_width", Value::Num(7)),
                    ("message_slot_index", Value::Num(2)),
                    ("sr_count", Value::Num(4)),
                    ("staging_register_index", Value::Num(6)),
                    ("staging_register_control_32", Value::Num(1)),
                    ("flow", Value::Name("end")),
                    ("fau_page_index", Value::Num(0)),
                    ("offset", Value::Num(0)),
                ],
            )
            .unwrap();
        assert_eq!(word, 0x78614608b9000040);
    }

    #[test]
    fn missing_field_is_an_error() {
        let asm = Assembler::new();
        assert!(asm.encode("IADD_IMM", Some("i32"), &[]).is_err());
        assert!(asm.encode("NOT_AN_INSTRUCTION", None, &[]).is_err());
    }
}
