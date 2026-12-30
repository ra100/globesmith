//! Translates WGSL into the pieces that Blender's `gpu` module builds a shader
//! from, so that Blender draws the planet with the app's own shader.
//!
//! Blender wants to declare textures, buffers, inputs and outputs itself
//! (`GPUShaderCreateInfo`). naga writes a complete GLSL file, so its declarations
//! are taken out and listed as [`Resource`]s.

use std::collections::HashMap;

use naga::back::glsl;
use naga::valid::{Capabilities, ValidationFlags, Validator};
use serde::Serialize;

/// Length given to arrays whose size the shader leaves open: Blender's Python
/// cannot declare those. Their data has to fill it. The longest is the page table
/// of the fine terrain.
pub const OPEN_ARRAY_LENGTH: usize = crate::terrain_detail::MOST_PAGES as usize;

/// A fragment shader for Blender.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Program {
    /// The structs of its buffers, each after those it uses.
    pub typedefs: String,
    pub source: String,
    pub resources: Vec<Resource>,
    /// Names of its colors, in order.
    pub outputs: Vec<String>,
    /// Name of its only input, the place in the picture from 0 to 1.
    pub input: String,
}

/// Something that the shader reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Resource {
    /// Its binding in the WGSL.
    pub binding: u32,
    pub name: String,
    #[serde(flatten)]
    pub kind: ResourceKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResourceKind {
    Cube,
    Picture,
    /// A uniform buffer of this struct.
    Uniform {
        of: String,
    },
    /// A storage buffer of this struct, only read.
    Storage {
        of: String,
    },
}

/// Translates the fragment shader `entry_point` of `wgsl`.
pub fn translate(wgsl: &str, entry_point: &str) -> Result<Program, String> {
    let module = naga::front::wgsl::parse_str(wgsl).map_err(|e| e.emit_to_string(wgsl))?;
    let info = Validator::new(ValidationFlags::all(), Capabilities::empty())
        .validate(&module)
        .map_err(|e| e.emit_to_string(wgsl))?;
    let bindings = module
        .global_variables
        .iter()
        .filter_map(|(_, variable)| variable.binding)
        .map(|binding| (binding, binding.binding as u8))
        .collect();
    let options = glsl::Options {
        version: glsl::Version::Desktop(450),
        // Blender turns the picture over itself.
        writer_flags: glsl::WriterFlags::empty(),
        binding_map: bindings,
        zero_initialize_workgroup_memory: true,
    };
    let pipeline = glsl::PipelineOptions {
        shader_stage: naga::ShaderStage::Fragment,
        entry_point: entry_point.to_owned(),
        multiview: None,
    };
    let mut glsl = String::new();
    glsl::Writer::new(
        &mut glsl,
        &module,
        &info,
        &options,
        &pipeline,
        naga::proc::BoundsCheckPolicies::default(),
    )
    .and_then(|mut writer| writer.write())
    .map_err(|e| format!("{entry_point} has no GLSL: {e}"))?;
    split(&glsl)
}

/// The name in front of a declaration's semicolon.
fn declared_name(declaration: &str) -> Option<&str> {
    declaration
        .trim_end()
        .trim_end_matches(';')
        .rsplit(' ')
        .next()
}

/// The binding in a `layout(...)`.
fn binding_of(layout: &str) -> Option<u32> {
    let (_, rest) = layout.split_once("binding = ")?;
    let digits = rest.find(|c: char| !c.is_ascii_digit())?;
    rest[..digits].parse().ok()
}

/// Takes the declarations out of a GLSL file as naga writes it.
fn split(glsl: &str) -> Result<Program, String> {
    let mut structs = Vec::new();
    let mut resources = Vec::new();
    let mut outputs = Vec::new();
    let mut input = None;
    let mut source = String::with_capacity(glsl.len());
    let mut lines = glsl.lines();
    while let Some(line) = lines.next() {
        let is_block = line.starts_with("struct ") || line.contains(" buffer ");
        let mut declaration = line.to_owned();
        if is_block && !line.ends_with(';') {
            for next in lines.by_ref() {
                declaration.push('\n');
                declaration.push_str(next);
                if next.starts_with('}') {
                    break;
                }
            }
        }
        let unknown = || format!("Blender cannot declare this: {line}");
        if let Some(rest) = line.strip_prefix("struct ") {
            let name = rest.split([' ', '{']).next().ok_or_else(unknown)?;
            structs.push((name.to_owned(), declaration));
        } else if line.starts_with("#version")
            || line.starts_with("#extension")
            || line.starts_with("precision ")
        {
        } else if line.starts_with("layout(") {
            let mut name = declared_name(&declaration).ok_or_else(unknown)?.to_owned();
            if line.contains(" out vec4 ") {
                outputs.push(name);
                continue;
            }
            if line.contains(" in vec2 ") {
                input = Some(name);
                continue;
            }
            let binding = binding_of(line).ok_or_else(unknown)?;
            let kind = if line.contains(" samplerCube ") {
                ResourceKind::Cube
            } else if line.contains(" sampler2D ") {
                ResourceKind::Picture
            } else {
                let (_, rest) = declaration.split_once('{').ok_or_else(unknown)?;
                let (members, _) = rest.rsplit_once('}').ok_or_else(unknown)?;
                if line.contains("std140") {
                    // `{ Settings name; };`
                    let mut words = members.split([' ', ';']).filter(|word| !word.is_empty());
                    let of = words.next().ok_or_else(unknown)?;
                    words.next().ok_or_else(unknown)?.clone_into(&mut name);
                    ResourceKind::Uniform { of: of.to_owned() }
                } else {
                    let of = format!("StorageBinding{binding}");
                    let members = members.replace("[]", &format!("[{OPEN_ARRAY_LENGTH}]"));
                    structs.push((of.clone(), format!("struct {of} {{{members}}};")));
                    ResourceKind::Storage { of }
                }
            };
            resources.push(Resource {
                binding,
                name,
                kind,
            });
        } else {
            source.push_str(line);
            source.push('\n');
        }
    }
    let used = used_by_buffers(&structs, &resources);
    let mut typedefs = String::new();
    let mut others = String::new();
    // naga writes a struct after those it uses.
    for (name, declaration) in &structs {
        let part = if used.contains(&name.as_str()) {
            &mut typedefs
        } else {
            &mut others
        };
        part.push_str(declaration);
        part.push('\n');
    }
    Ok(Program {
        typedefs,
        source: [others, source].concat(),
        resources,
        outputs,
        input: input.ok_or("the shader has no place in the picture")?,
    })
}

/// Names of the structs that buffers hold, directly or in others.
fn used_by_buffers<'a>(structs: &'a [(String, String)], resources: &'a [Resource]) -> Vec<&'a str> {
    let declarations: HashMap<&str, &str> = structs
        .iter()
        .map(|(name, declaration)| (name.as_str(), declaration.as_str()))
        .collect();
    let mut open: Vec<&str> = resources
        .iter()
        .filter_map(|resource| match &resource.kind {
            ResourceKind::Uniform { of } | ResourceKind::Storage { of } => Some(of.as_str()),
            ResourceKind::Cube | ResourceKind::Picture => None,
        })
        .collect();
    let mut used = Vec::new();
    while let Some(name) = open.pop() {
        if used.contains(&name) {
            continue;
        }
        used.push(name);
        let words = declarations[name].split(|c: char| !c.is_alphanumeric() && c != '_');
        open.extend(words.filter(|word| declarations.contains_key(word)));
    }
    used
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHADER: &str = "
        struct Inner { a: vec3<f32>, b: f32 }
        struct Settings { inner: Inner, scale: f32 }
        struct Pages { count: u32, slots: array<Inner> }
        struct Unshared { value: f32 }
        struct Input { @location(0) uv: vec2<f32> }
        struct Output { @location(0) color: vec4<f32>, @location(1) other: vec4<f32> }
        @group(0) @binding(0) var<uniform> settings: Settings;
        @group(0) @binding(1) var ground: texture_cube<f32>;
        @group(0) @binding(2) var linear: sampler;
        @group(0) @binding(5) var picture: texture_2d<f32>;
        @group(0) @binding(9) var<storage, read> pages: Pages;
        @group(0) @binding(10) var unused: texture_2d<f32>;
        fn half_of(v: Unshared) -> f32 { return 0.5 * v.value; }
        @fragment fn fs_main(in: Input) -> Output {
            let color = textureSample(ground, linear, settings.inner.a)
                + textureSample(picture, linear, in.uv);
            let slot = pages.slots[pages.count].b + half_of(Unshared(settings.scale));
            return Output(color, vec4<f32>(slot));
        }";

    #[test]
    fn declarations_become_a_list() {
        let program = translate(SHADER, "fs_main").expect("GLSL");
        let kinds: Vec<_> = program
            .resources
            .iter()
            .map(|resource| (resource.binding, &resource.kind))
            .collect();
        let of = |name: &str| name.to_owned();
        assert_eq!(kinds.len(), 4, "{kinds:?}");
        for expected in [
            (0, &ResourceKind::Uniform { of: of("Settings") }),
            (1, &ResourceKind::Cube),
            (5, &ResourceKind::Picture),
            (
                9,
                &ResourceKind::Storage {
                    of: of("StorageBinding9"),
                },
            ),
        ] {
            assert!(kinds.contains(&expected), "{kinds:?}");
        }
        assert_eq!(program.outputs.len(), 2);
        for resource in &program.resources {
            assert!(resource.name.starts_with("_group_0"), "{resource:?}");
            assert!(program.source.contains(&resource.name), "{resource:?}");
        }
        assert!(!program.source.contains("layout("), "{}", program.source);
        assert!(!program.source.contains('#'), "{}", program.source);
    }

    #[test]
    fn structs_of_buffers_come_in_order_and_open_arrays_get_a_length() {
        let program = translate(SHADER, "fs_main").expect("GLSL");
        let place = |text: &str| program.typedefs.find(text).expect(text);
        assert!(place("struct Inner") < place("struct Settings"));
        assert!(place("struct Inner") < place("struct StorageBinding9"));
        assert!(
            program
                .typedefs
                .contains(&format!("slots[{OPEN_ARRAY_LENGTH}]"))
        );
        assert!(!program.typedefs.contains("Unshared"));
        assert!(program.source.contains("struct Unshared"));
    }

    #[test]
    fn a_shader_with_an_error_says_where() {
        let error = translate("fn broken( {", "fs_main").expect_err("an error");
        assert!(error.contains("broken"), "{error}");
    }
}
