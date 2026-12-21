use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;

use ourea::viewer::{self, Settings};
use ourea::world::{Dimension, parse_center};

#[derive(Parser)]
#[command(
    name = "ourea-3d",
    version,
    about = "3D viewer for Minecraft worlds (Java Edition, 1.2 to 26.x) and schematics."
)]
struct Args {
    #[arg(
        help = "World folder (the one holding level.dat), a `region` folder, or a schematic (.litematic, .schem, .schematic, .nbt)"
    )]
    world: PathBuf,

    #[arg(short, long, value_enum, default_value_t = Dimension::Overworld, help = "Dimension to load")]
    dimension: Dimension,

    #[arg(
        long,
        value_parser = parse_center,
        allow_hyphen_values = true,
        default_value = "0,0",
        help = "Centre of the area to load, in block coordinates `x,z`"
    )]
    center: (i32, i32),

    #[arg(
        short,
        long,
        default_value_t = 256,
        value_parser = clap::value_parser!(u32).range(16..=2048),
        help = "Radius of the loaded area, in blocks (beyond 1,000, expect to use a lot of memory)"
    )]
    radius: u32,

    #[arg(
        long,
        value_parser = parse_position,
        allow_hyphen_values = true,
        help = "Starting camera position `x,y,z`, looking at the centre (default: high up, to the south)"
    )]
    camera: Option<[f32; 3]>,

    #[arg(
        long,
        value_parser = parse_time,
        default_value = "noon",
        help = "Time of day to start at: `morning`, `noon`, `sunset`, `night` or an hour like `16:30`"
    )]
    time: f32,

    #[arg(
        long,
        value_name = "MINUTES",
        value_parser = parse_minutes,
        help = "Let time go by, a whole day lasting this many minutes (20 in the game; C starts or stops it)"
    )]
    cycle: Option<f32>,

    #[arg(long, help = "No sun shadows, for slower graphics cards")]
    no_shadows: bool,

    #[arg(long, help = "Save the starting view to this PNG file, then quit")]
    screenshot: Option<PathBuf>,

    #[arg(long, help = "Game jar to read textures from (default: the world's version, found next to saves/)")]
    jar: Option<PathBuf>,

    #[arg(long, help = "Flat colours, without the game's textures")]
    no_textures: bool,
}

fn parse_position(value: &str) -> Result<[f32; 3], String> {
    let parts: Vec<&str> = value.split(',').collect();
    let [x, y, z] = parts[..] else {
        return Err("expected format: x,y,z (for example 100,120,-40)".to_owned());
    };
    let parse = |s: &str| s.trim().parse::<f32>().map_err(|e| format!("'{s}': {e}"));
    Ok([parse(x)?, parse(y)?, parse(z)?])
}

/// Hours from 0 to 24.
fn parse_time(value: &str) -> Result<f32, String> {
    let error = || format!("'{value}': expected `morning`, `noon`, `sunset`, `night` or an hour (for example 16:30)");
    let (hours, minutes) = match value {
        "morning" => (7, 30),
        "noon" => (12, 0),
        "sunset" => (17, 10),
        "night" => (0, 0),
        _ => {
            let (hours, minutes) = value.split_once(':').unwrap_or((value, "0"));
            (hours.parse::<u32>().map_err(|_| error())?, minutes.parse::<u32>().map_err(|_| error())?)
        }
    };
    if hours > 24 || minutes > 59 {
        return Err(error());
    }
    Ok((hours as f32 + minutes as f32 / 60.0) % 24.0)
}

fn parse_minutes(value: &str) -> Result<f32, String> {
    match value.parse::<f32>() {
        Ok(minutes) if minutes >= 0.1 && minutes.is_finite() => Ok(minutes),
        _ => Err("expected a number of minutes, 0.1 at least".to_owned()),
    }
}

fn main() -> Result<()> {
    let args = Args::parse();
    viewer::run(Settings {
        world: args.world,
        dimension: args.dimension,
        center: args.center,
        radius: args.radius,
        camera_position: args.camera,
        hour: args.time,
        cycle: args.cycle,
        shadows: !args.no_shadows,
        screenshot: args.screenshot,
        jar: args.jar,
        textures: !args.no_textures,
    })
}
