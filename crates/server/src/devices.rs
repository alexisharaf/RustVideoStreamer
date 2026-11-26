//! Перечисление и выбор устройств захвата: камер (nokhwa) и микрофонов (cpal).

use anyhow::{anyhow, Context, Result};
use cpal::{
    traits::{DeviceTrait, HostTrait},
    Device,
};
use nokhwa::{
    native_api_backend,
    query,
    utils::{ApiBackend, CameraIndex, CameraInfo},
};

/// Камеры, которые видит системный бэкенд.
pub fn list_cameras() -> Result<Vec<CameraInfo>> {
    let backend = native_api_backend().unwrap_or(ApiBackend::Auto);
    query(backend).context("не удалось перечислить камеры")
}

/// Все устройства, поддерживающие захват звука, в порядке перечисления системой.
pub fn list_audio_inputs() -> Result<Vec<Device>> {
    let host = cpal::default_host();
    let devices = host
        .input_devices()
        .context("не удалось перечислить аудиоустройства")?;
    Ok(devices.collect())
}

/// Печать списков устройств для `--list-devices`.
pub fn print_all() -> Result<()> {
    println!("Камеры:");
    match list_cameras() {
        Ok(cameras) if !cameras.is_empty() => {
            for (i, info) in cameras.iter().enumerate() {
                println!(
                    "  [{}] {} (index: {})",
                    i,
                    info.human_name(),
                    info.index()
                );
            }
        }
        Ok(_) => println!("  не найдены"),
        Err(err) => println!("  недоступны: {err:#}"),
    }

    println!("\nМикрофоны (устройства ввода):");
    match list_audio_inputs() {
        Ok(devices) if !devices.is_empty() => {
            let default = cpal::default_host().default_input_device();
            for (i, device) in devices.iter().enumerate() {
                let name = device_name(device);
                let mark = if default.as_ref() == Some(device) {
                    "по умолчанию"
                } else {
                    ""
                };
                println!("  [{i}] {name}{mark}");
            }
        }
        Ok(_) => println!("  не найдены"),
        Err(err) => println!("  недоступны: {err:#}"),
    }
    Ok(())
}

fn device_name(device: &Device) -> String {
    device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| device.to_string())
}

/// Преобразует `--camera` в индекс nokhwa: число или подстроку имени из `--list-devices`.
pub fn resolve_camera(selector: &str) -> Result<CameraIndex> {
    let cameras = match list_cameras() {
        Ok(cameras) => cameras,
        Err(err) => {
            if let Ok(index) = selector.parse::<u32>() {
                return Ok(CameraIndex::Index(index));
            }
            return Err(anyhow!(
                "не удалось выбрать камеру '{selector}': {err:#}"
            ));
        }
    };

    if let Ok(number) = selector.parse::<u32>() {
        // Сначала ищем камеру с таким системным индексом, затем — по позиции в списке.
        if let Some(info) = cameras.iter().find(|info| {
            info.index()
                .as_index()
                .map(|index| index == number)
                .unwrap_or(false)
        }) {
            return Ok(info.index().clone());
        }
        if let Some(info) = cameras.get(number as usize) {
            return Ok(info.index().clone());
        }
        return Err(anyhow!(
            "камера #{number} не найдена; доступные камеры: {}",
            camera_names(&cameras)
        ));
    }

    let needle = selector.to_lowercase();
    if let Some(info) = cameras
        .iter()
        .find(|info| info.human_name().to_lowercase() == needle)
        .or_else(|| {
            cameras
                .iter()
                .find(|info| info.human_name().to_lowercase().contains(&needle))
        })
        .or_else(|| {
            cameras
                .iter()
                .find(|info| info.description().to_lowercase().contains(&needle))
        })
    {
        return Ok(info.index().clone());
    }

    Err(anyhow!(
        "камера '{selector}' не найдена; доступные камеры: {}",
        camera_names(&cameras)
    ))
}

fn camera_names(cameras: &[CameraInfo]) -> String {
    if cameras.is_empty() {
        return "нет".to_string();
    }
    cameras
        .iter()
        .map(|info| info.human_name())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Преобразует `--audio-device` в cpal::Device: число, подстрока имени или default.
pub fn resolve_audio_device(selector: Option<&str>) -> Result<Device> {
    let host = cpal::default_host();
    let Some(selector) = selector.filter(|value| !value.is_empty()) else {
        return host
            .default_input_device()
            .ok_or_else(|| anyhow!("микрофон по умолчанию не найден"));
    };

    let devices = list_audio_inputs()?;
    if devices.is_empty() {
        return Err(anyhow!("микрофоны не найдены"));
    }

    if let Ok(number) = selector.parse::<usize>() {
        return devices
            .get(number)
            .cloned()
            .ok_or_else(|| anyhow!("микрофон #{number} не найден; всего: {}", devices.len()));
    }

    if let Some(device) = devices
        .iter()
        .find(|device| device_name(device).eq_ignore_ascii_case(selector))
        .or_else(|| {
            devices.iter().find(|device| {
                device_name(device)
                    .to_lowercase()
                    .contains(&selector.to_lowercase())
            })
        })
    {
        return Ok(device.clone());
    }

    Err(anyhow!(
        "микрофон '{selector}' не найден; доступные микрофоны: {}",
        devices
            .iter()
            .map(device_name)
            .collect::<Vec<_>>()
            .join(", ")
    ))
}
