# Changelog

## [2.1.1](https://github.com/bolorundurovj/screenr/compare/v2.1.0...v2.1.1) (2027-01-01)

# [2.1.0](https://github.com/bolorundurovj/screenr/compare/v2.0.1...v2.1.0) (2027-01-01)

### Bug Fixes

* keep the container on retime and speed up vp9 ([27303b2](https://github.com/bolorundurovj/screenr/commit/27303b28cd59933a4e73d378d4aea29caa27f8e4))
* keep the control bar out of recordings ([20ab176](https://github.com/bolorundurovj/screenr/commit/20ab17635bd8bc9380b99e639b9dd154eac03946))
* reopen the screen recorder on windows after the first take ([97a38fc](https://github.com/bolorundurovj/screenr/commit/97a38fca72300f346656a3414f4303c3631e48f6))
* run frontend tests once in test:all ([8b95551](https://github.com/bolorundurovj/screenr/commit/8b95551093c4f464d9a3278d89d301c2cf91e529))

### Features

* check for updates in the app ([d9173a1](https://github.com/bolorundurovj/screenr/commit/d9173a1b4dc17bb143b40c953efb161a39d6c749))
* draw the cursor into recordings ([7da6932](https://github.com/bolorundurovj/screenr/commit/7da6932f26e0b21aecc2144b1ba54c17392d7209))
* library thumbnails and durations ([705aa57](https://github.com/bolorundurovj/screenr/commit/705aa5755d14a6c929f9f818d50d234bcddb66e8))
* live drawing on the recorded display ([95152e5](https://github.com/bolorundurovj/screenr/commit/95152e56e1cc255006a2f3f37d0a65d048022999))
* overlay theme and configurable shortcut ([e9c0f65](https://github.com/bolorundurovj/screenr/commit/e9c0f6535f72a619e1f62bb5661a677b17d04764))
* precise trim, real mp4 export, async exports and gif listing ([69e7f92](https://github.com/bolorundurovj/screenr/commit/69e7f92a091ceecdce0c74b99286a0a193d72946))
* real desktop layout and streamed window capture on windows ([9a7efd1](https://github.com/bolorundurovj/screenr/commit/9a7efd183945b7e91499bd0c02ee670259855f52))
* seek bar and trim timeline in review ([347c174](https://github.com/bolorundurovj/screenr/commit/347c174f6a10f369a027fddc4c4a94139f0e4e45))
* system sound, encoder status, mic sync and failed start recovery ([ba0af32](https://github.com/bolorundurovj/screenr/commit/ba0af3232f75a4154c51e4213c78e03c40751d98))
* transcription and srt subtitles ([b1df52b](https://github.com/bolorundurovj/screenr/commit/b1df52b56714c48db55c00de0ad94215894823ef))

## [2.0.1](https://github.com/bolorundurovj/screenr/compare/v2.0.0...v2.0.1) (2026-09-02)

### Bug Fixes

* enable macos private api for the transparent overlay ([#60](https://github.com/bolorundurovj/screenr/issues/60)) ([d46016b](https://github.com/bolorundurovj/screenr/commit/d46016b6d68d21807c64d30f699c02771437ed66))

# [2.0.0](https://github.com/bolorundurovj/screenr/compare/v1.2.1...v2.0.0) (2026-09-02)

* feat!: ScreenR v2, five screens and a native capture pipeline (#59) ([b038e12](https://github.com/bolorundurovj/screenr/commit/b038e125069abdccaeaaf838d543608368a7f89e)), closes [#59](https://github.com/bolorundurovj/screenr/issues/59)

### BREAKING CHANGES

* start_recording takes sourceIds instead of sourceId and
  path, and settings move to a settings.json in the OS config dir.

  * test: add contract, unit and integration coverage

  * perf: optimise dev builds for per-pixel work

  Compositing cost 433ms a frame unoptimised, capping tauri dev recordings
  near 1.5fps. Optimising dependencies alone is not enough: the generic
  half of image monomorphises into this crate.

  * ci: add CI workflows for frontend and Rust, update release dependencies

  * refactor: improve sorting of takes by modified time using Reverse

## [1.2.1](https://github.com/bolorundurovj/screenr/compare/v1.2.0...v1.2.1) (2026-08-22)

# [1.2.0](https://github.com/bolorundurovj/screenr/compare/v1.1.3...v1.2.0) (2026-08-05)

### Bug Fixes

* add libgbm-dev and rollback release to trigger clean pipeline ([1316e41](https://github.com/bolorundurovj/screenr/commit/1316e4124cac213a974fbfd4dffdd3907aeb3dbf))
* add missing linux dependencies for xcap ([1af69e9](https://github.com/bolorundurovj/screenr/commit/1af69e911ef11fb3b048447c361f6f43e8caff3d))
* rollback versions and restore erased Cargo.toml dependencies ([c6bff67](https://github.com/bolorundurovj/screenr/commit/c6bff677190be42c81ae42cf2be978b2e1761335))
* rollback versions to trigger clean release ([1152929](https://github.com/bolorundurovj/screenr/commit/11529294139b4ce698c42dcf666738e8d5a949af))

### Features

* migrate capture engine to native Rust (xcap + ffmpeg) ([a50940c](https://github.com/bolorundurovj/screenr/commit/a50940cb8a438ac4ab688dea1a2e615230542bf4)), closes [high-performance](https://github.com/hi/issues/performance)

## [1.1.3](https://github.com/bolorundurovj/screenr/compare/v1.1.2...v1.1.3) (2026-08-05)

## [1.1.2](https://github.com/bolorundurovj/screenr/compare/v1.1.1...v1.1.2) (2026-08-05)

## [1.1.1](https://github.com/bolorundurovj/screenr/compare/v1.1.0...v1.1.1) (2026-08-05)

# [1.1.0](https://github.com/bolorundurovj/screenr/compare/v1.0.3...v1.1.0) (2026-08-05)

### Bug Fixes

* use IPC instead of deprecated remote module for video source selection ([47d2acb](https://github.com/bolorundurovj/screenr/commit/47d2acbb24262a0b718b104102a9d9fe73bc3b83))

### Features

* Move away from deprecated methods ([#53](https://github.com/bolorundurovj/screenr/issues/53)) ([292c33a](https://github.com/bolorundurovj/screenr/commit/292c33ad95b940894142b04290f5d85d38413bc9)), closes [#50](https://github.com/bolorundurovj/screenr/issues/50) [#51](https://github.com/bolorundurovj/screenr/issues/51)

## [1.0.3](https://github.com/bolorundurovj/screenr/compare/v1.0.2...v1.0.3) (2023-12-29)
