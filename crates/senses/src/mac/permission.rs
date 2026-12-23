// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the person allowed this program to do, and asking for it.

use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_application_services::{
    kAXTrustedCheckOptionPrompt, AXIsProcessTrusted, AXIsProcessTrustedWithOptions,
};
use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
use objc2_core_foundation::{CFBoolean, CFDictionary};
use objc2_core_graphics::CGPreflightPostEventAccess;
use objc2_foundation::{NSOperatingSystemVersion, NSProcessInfo};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Allowed,
    NotAllowed,
    /// The system has never asked the person.
    NotAsked,
}

pub fn microphone() -> Access {
    // SAFETY: a constant of the framework, and a class method that takes it.
    let status = unsafe {
        match AVMediaTypeAudio {
            Some(audio) => AVCaptureDevice::authorizationStatusForMediaType(audio),
            None => return Access::NotAllowed,
        }
    };
    match status {
        AVAuthorizationStatus::Authorized => Access::Allowed,
        AVAuthorizationStatus::NotDetermined => Access::NotAsked,
        _ => Access::NotAllowed,
    }
}

/// Shows the system's question about the microphone, if it was never asked.
/// `answered` runs later, on a thread of the system's.
pub fn ask_microphone(answered: impl Fn(bool) + Send + Sync + 'static) {
    let block = RcBlock::new(move |allowed: Bool| answered(allowed.as_bool()));
    // SAFETY: the block may be called on any thread; `answered` is `Send` and
    // `Sync`, and the system keeps its own reference to the block.
    unsafe {
        if let Some(audio) = AVMediaTypeAudio {
            AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &block);
        }
    }
}

/// Whether this program may type into other apps.
///
/// From macOS 27.3 sending keys is allowed apart from reading other apps, and
/// both are needed. Before it the second answer means nothing.
pub fn typing() -> bool {
    // SAFETY: takes nothing and only reads.
    let trusted = unsafe { AXIsProcessTrusted() };
    trusted && (!keys_are_apart() || CGPreflightPostEventAccess())
}

/// Asks the system to show the person where to allow typing. From macOS 27.3
/// nothing appears: the person adds the program in the settings by hand and
/// starts it again.
pub fn ask_typing() {
    // SAFETY: the option is a constant of the framework, and its value is a
    // boolean, as it asks for.
    unsafe {
        let options =
            CFDictionary::from_slices(&[kAXTrustedCheckOptionPrompt], &[CFBoolean::new(true)]);
        AXIsProcessTrustedWithOptions(Some(options.as_opaque()));
    }
}

fn keys_are_apart() -> bool {
    NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(NSOperatingSystemVersion {
        majorVersion: 27,
        minorVersion: 3,
        patchVersion: 0,
    })
}
