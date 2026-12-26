//! Draw signatures for world objects whose vertex position path has been traced.

use std::path::Path;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PoseLayout {
    Rigid,
    Skinned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InstanceSource {
    Single,
    ObjectBuffer,
    BoneBuffer,
}

impl InstanceSource {
    pub(super) fn slot(self) -> Option<usize> {
        match self {
            Self::Single => None,
            Self::ObjectBuffer => Some(0),
            Self::BoneBuffer => Some(3),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Rule {
    pub(super) shader: u64,
    pub(super) count: u32,
    pub(super) start: u32,
    pub(super) base: i32,
    pub(super) layout: PoseLayout,
    pub(super) instance: InstanceSource,
}

impl Rule {
    pub(super) fn matches(self, shader: u64, count: u32, start: u32, base: i32) -> bool {
        (self.shader, self.count, self.start, self.base) == (shader, count, start, base)
    }
}

const FAN: [Rule; 1] = [Rule {
    shader: 0xa38f7cd233bce12b,
    count: 756,
    start: 0,
    base: 0,
    layout: PoseLayout::Skinned,
    instance: InstanceSource::Single,
}];
pub(super) const MAX_RULES: usize = u64::BITS as usize;
static FAN_LIVE: OnceLock<bool> = OnceLock::new();
static FAN_PROBE: OnceLock<bool> = OnceLock::new();
static EXTERNAL: OnceLock<Option<Vec<Rule>>> = OnceLock::new();
static AUTOMATIC_NPC: OnceLock<bool> = OnceLock::new();

const NPC_SKIN: u64 = 0xe8d9d3694e695620;
const NPC_CLOTH: u64 = 0xd891ad7e48b5bad9;
const NPC_SKIN_VARIANT: u64 = 0x770c83a8fe827e31;

pub(super) fn npc_vertex_shader(hash: u64) -> bool {
    matches!(hash, NPC_SKIN | NPC_CLOTH | NPC_SKIN_VARIANT)
}

/// Validated opaque G-buffer material shaders. The replay pixel shader does
/// not reproduce alpha testing or custom depth.
pub(super) fn npc_material(vertex: u64, pixel: u64) -> bool {
    matches!((vertex, pixel),
        (NPC_SKIN, 0x383a1668d62c3bff | 0x42cd0fa64402bd83)
        | (NPC_CLOTH, 0xbbba4f3a2e39257e | 0xff71df2693a9ec89)
        | (NPC_SKIN_VARIANT, 0x29d2e0fb516d1803 | 0xdee6b2da6815278c))
}

pub(super) fn npc_uses_object_offset(vertex: u64) -> bool {
    vertex != NPC_CLOTH
}

fn fan_live() -> bool {
    *FAN_LIVE.get_or_init(|| std::env::var("FC3_TAA_FAN_RESOLVE").as_deref() == Ok("1"))
}

pub(super) fn fan_profile() -> bool {
    fan_live() || *FAN_PROBE.get_or_init(|| std::env::var("FC3_TAA_FAN_PROBE").as_deref() == Ok("1"))
}

fn external() -> Option<&'static [Rule]> {
    EXTERNAL.get_or_init(|| {
        let path = std::env::var_os("FC3_TAA_OBJECT_RULES")?;
        match read_rules(Path::new(&path)) {
            Ok(rules) => {
                log::info!("[object vectors] loaded {} world draw rules", rules.len());
                Some(rules)
            }
            Err(error) => {
                log::warn!("[object vectors] profile rejected: {error}");
                None
            }
        }
    }).as_deref()
}

pub(super) fn live() -> bool {
    fan_live() || external().is_some() || automatic_npc()
}

pub(super) fn automatic_npc() -> bool {
    *AUTOMATIC_NPC.get_or_init(|| {
        let enabled = std::env::var("FC3_TAA_AUTO_NPC_VECTORS").as_deref() == Ok("1")
            && selected().is_none();
        if enabled { log::info!("[object vectors] automatic NPC matching enabled"); }
        enabled
    })
}

pub(super) fn selected() -> Option<&'static [Rule]> {
    if fan_profile() { Some(&FAN) } else { external() }
}

fn read_rules(path: &Path) -> Result<Vec<Rule>, String> {
    use std::io::Read;
    const MAX_BYTES: u64 = 16 * 1024;
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let mut text = String::new();
    file.take(MAX_BYTES + 1).read_to_string(&mut text).map_err(|error| error.to_string())?;
    if text.len() as u64 > MAX_BYTES {
        return Err("profile exceeds 16 KiB".into());
    }
    parse_rules(&text)
}

fn parse_rules(text: &str) -> Result<Vec<Rule>, String> {
    let mut rules: Vec<Rule> = Vec::new();
    for (index, line) in text.strip_prefix('\u{feff}').unwrap_or(text).lines().enumerate() {
        let fields: Vec<_> = line.split('#').next().unwrap_or_default().split_whitespace().collect();
        if fields.is_empty() { continue; }
        let err = |reason| format!("line {}: {reason}", index + 1);
        let [shader, layout, count, start, base, instance] = fields.as_slice() else {
            return Err(err("expected shader layout index-count start-index base-vertex instance-source"));
        };
        let shader = u64::from_str_radix(shader, 16).map_err(|_| err("invalid hexadecimal shader hash"))?;
        let count = count.parse().map_err(|_| err("invalid index count"))?;
        let start = start.parse().map_err(|_| err("invalid start index"))?;
        let base = base.parse().map_err(|_| err("invalid base vertex"))?;
        let layout = match *layout {
            "rigid" => PoseLayout::Rigid,
            "skinned" => PoseLayout::Skinned,
            _ => return Err(err("layout must be rigid or skinned")),
        };
        let instance = match *instance {
            "single" => InstanceSource::Single,
            "object-cb" => InstanceSource::ObjectBuffer,
            "bone-cb" if layout == PoseLayout::Skinned => InstanceSource::BoneBuffer,
            _ => return Err(err("invalid instance source for this layout")),
        };
        if shader == 0 || count < 3 || rules.iter().any(|rule| rule.matches(shader, count, start, base)) {
            return Err(err("zero shader, fewer than three indices, or duplicate draw signature"));
        }
        if rules.len() == MAX_RULES { return Err(err(&format!("maximum of {MAX_RULES} rules"))); }
        rules.push(Rule { shader, count, start, base, layout, instance });
    }
    if rules.is_empty() { return Err("profile has no rules".into()); }
    Ok(rules)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supports_exact_rigid_and_skinned_draw_ranges() {
        let rules = parse_rules("a38f7cd233bce12b skinned 756 0 0 bone-cb # blades\nc386478f2f9495eb rigid 630 24 -3 object-cb").unwrap();
        assert!(rules[0].matches(FAN[0].shader, 756, 0, 0));
        assert!(!rules[0].matches(FAN[0].shader, 756, 1, 0));
        assert_eq!(rules[0].instance.slot(), Some(3));
        assert!(rules[1].matches(0xc386478f2f9495eb, 630, 24, -3));
        assert_eq!(rules[1].instance.slot(), Some(0));
    }

    #[test]
    fn rejects_ambiguous_rules_and_invalid_bone_sources() {
        assert!(parse_rules("1 rigid 30 0 0 object-cb\n1 skinned 30 0 0 single").is_err());
        assert!(parse_rules("1 rigid 30 0 0 bone-cb").is_err());
    }

    #[test]
    fn automatic_npc_materials_require_a_verified_shader_pair() {
        assert!(npc_vertex_shader(NPC_CLOTH));
        assert!(npc_material(NPC_CLOTH, 0xbbba4f3a2e39257e));
        assert!(!npc_material(NPC_SKIN, 0xbbba4f3a2e39257e));
        assert!(!npc_material(NPC_SKIN, 0xacad02b87125d2d9)); // Viewmodel material.
        assert!(!npc_material(NPC_SKIN, 0));
        assert!(!npc_uses_object_offset(NPC_CLOTH));
        assert!(npc_uses_object_offset(NPC_SKIN_VARIANT));
    }
}
