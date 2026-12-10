// CLI wrapper around the shaderc lib; same interface as the old
// tools/compile_hlsl.exe:
//   compile_hlsl <shader.hlsl> <outdir> [stem]
// The optional third argument is the output filename stem (default "taa").
// Output files are always {stem}_vs_{variant}.cso and {stem}_ps_{variant}.cso
// with variants depth/nodepth.
//
// Exit codes: 0 all 4 blobs compiled+written+magic-checked, 1 compile/write
// failure, 2 usage/IO error, 3 d3dcompiler_47 load failure.

use std::path::PathBuf;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("usage: compile_hlsl <shader.hlsl> <outdir> [stem]");
        std::process::exit(2);
    }
    let src_path = PathBuf::from(&args[0]);
    let out_dir = PathBuf::from(&args[1]);
    let stem = args.get(2).map(|s| s.as_str()).unwrap_or("taa");

    let compiler = unsafe { shaderc::Compiler::load() }.unwrap_or_else(|e| {
        eprintln!("{}", e);
        std::process::exit(3);
    });

    match compiler.compile_source(&src_path, &out_dir, stem) {
        Err(e) => {
            eprintln!("FAIL {}: {}", src_path.display(), e);
            std::process::exit(1);
        }
        Ok(blobs) => {
            for b in &blobs {
                println!(
                    "OK   {:4} {:7} [{}] {} bytes DXBC -> {}",
                    b.stage, b.target, b.variant, b.bytes, b.path.display()
                );
            }
            if blobs.len() == 4 {
                println!("HARNESS PASS: 4/4 entry points compiled, bytecode written and magic-checked");
                std::process::exit(0);
            }
            eprintln!("HARNESS FAIL: produced {}/4 blobs", blobs.len());
            std::process::exit(1);
        }
    }
}