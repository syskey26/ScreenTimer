//! 全局键鼠活动监听。
//!
//! macOS 不用 `rdev::listen`：它的回调会对每个按键调用 HIToolbox 的 TIS/TSM
//! 接口查询键盘布局（`TSMGetInputSourceProperty`），这些接口要求在主线程
//! 调用，在事件监听线程触发 `dispatch_assert_queue_fail`，进程被 SIGTRAP
//! 直接杀死。改用自建只读 CGEventTap：只读事件类别、坐标和滚轮增量，从不
//! 把按键转成字符，也不触碰 TIS/TSM。

use rdev::{Button, Event, EventType, Key};
use std::time::SystemTime;

/// macOS `CGEventType` 中与活动判定相关的稳定子集。
///
/// 原始值与 `CGEventType` 保持一致（`kCGEventLeftMouseDown`=1 …
/// `kCGEventScrollWheel`=22），供纯映射与 FFI 两侧共用。
///
/// 仅被 macOS 的 tap 实现和单元测试使用，其余平台由测试覆盖。
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapEventKind {
    LeftMouseDown,
    LeftMouseUp,
    RightMouseDown,
    RightMouseUp,
    MouseMoved,
    LeftMouseDragged,
    RightMouseDragged,
    KeyDown,
    KeyUp,
    FlagsChanged,
    ScrollWheel,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl TapEventKind {
    pub const ALL: [TapEventKind; 11] = [
        TapEventKind::LeftMouseDown,
        TapEventKind::LeftMouseUp,
        TapEventKind::RightMouseDown,
        TapEventKind::RightMouseUp,
        TapEventKind::MouseMoved,
        TapEventKind::LeftMouseDragged,
        TapEventKind::RightMouseDragged,
        TapEventKind::KeyDown,
        TapEventKind::KeyUp,
        TapEventKind::FlagsChanged,
        TapEventKind::ScrollWheel,
    ];

    /// `CGEventType` 原始值。
    const fn raw_value(self) -> u32 {
        match self {
            TapEventKind::LeftMouseDown => 1,
            TapEventKind::LeftMouseUp => 2,
            TapEventKind::RightMouseDown => 3,
            TapEventKind::RightMouseUp => 4,
            TapEventKind::MouseMoved => 5,
            TapEventKind::LeftMouseDragged => 6,
            TapEventKind::RightMouseDragged => 7,
            TapEventKind::KeyDown => 10,
            TapEventKind::KeyUp => 11,
            TapEventKind::FlagsChanged => 12,
            TapEventKind::ScrollWheel => 22,
        }
    }

    /// 只有已知活动类别返回 `Some`；tap 被系统禁用等内部事件返回 `None`。
    const fn from_raw(raw: u32) -> Option<TapEventKind> {
        match raw {
            1 => Some(TapEventKind::LeftMouseDown),
            2 => Some(TapEventKind::LeftMouseUp),
            3 => Some(TapEventKind::RightMouseDown),
            4 => Some(TapEventKind::RightMouseUp),
            5 => Some(TapEventKind::MouseMoved),
            6 => Some(TapEventKind::LeftMouseDragged),
            7 => Some(TapEventKind::RightMouseDragged),
            10 => Some(TapEventKind::KeyDown),
            11 => Some(TapEventKind::KeyUp),
            12 => Some(TapEventKind::FlagsChanged),
            22 => Some(TapEventKind::ScrollWheel),
            _ => None,
        }
    }
}

/// 已剥去 Apple 类型的 tap 事件载荷。
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Copy, Debug)]
pub struct TapEvent {
    kind: TapEventKind,
    location: (f64, f64),
    keycode: u16,
    wheel_deltas: (i64, i64),
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl TapEvent {
    pub fn button(kind: TapEventKind) -> Self {
        Self {
            kind,
            location: (0.0, 0.0),
            keycode: 0,
            wheel_deltas: (0, 0),
        }
    }

    pub fn moved(kind: TapEventKind, x: f64, y: f64) -> Self {
        Self {
            kind,
            location: (x, y),
            keycode: 0,
            wheel_deltas: (0, 0),
        }
    }

    pub fn key(kind: TapEventKind, keycode: u16) -> Self {
        Self {
            kind,
            location: (0.0, 0.0),
            keycode,
            wheel_deltas: (0, 0),
        }
    }

    pub fn wheel(kind: TapEventKind, delta_x: i64, delta_y: i64) -> Self {
        Self {
            kind,
            location: (0.0, 0.0),
            keycode: 0,
            wheel_deltas: (delta_x, delta_y),
        }
    }

    /// 映射为 rdev 事件。只关心活动与否，从不读取按键字符。
    pub fn into_rdev_event(self) -> Event {
        let event_type = match self.kind {
            TapEventKind::LeftMouseDown => EventType::ButtonPress(Button::Left),
            TapEventKind::LeftMouseUp => EventType::ButtonRelease(Button::Left),
            TapEventKind::RightMouseDown => EventType::ButtonPress(Button::Right),
            TapEventKind::RightMouseUp => EventType::ButtonRelease(Button::Right),
            // 拖拽本身就是操作，按移动处理。
            TapEventKind::MouseMoved
            | TapEventKind::LeftMouseDragged
            | TapEventKind::RightMouseDragged => EventType::MouseMove {
                x: self.location.0,
                y: self.location.1,
            },
            // 修饰键通过 FlagsChanged 到达，同样视为按键活动。
            TapEventKind::KeyDown | TapEventKind::FlagsChanged => {
                EventType::KeyPress(Key::Unknown(u32::from(self.keycode)))
            }
            TapEventKind::KeyUp => EventType::KeyRelease(Key::Unknown(u32::from(self.keycode))),
            TapEventKind::ScrollWheel => EventType::Wheel {
                delta_x: self.wheel_deltas.0,
                delta_y: self.wheel_deltas.1,
            },
        };
        Event {
            time: SystemTime::now(),
            name: None,
            event_type,
        }
    }
}

/// 与 rdev 在 macOS 所用一致的事件掩码。
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn activity_event_mask() -> u64 {
    TapEventKind::ALL
        .iter()
        .fold(0, |mask, kind| mask | (1 << kind.raw_value()))
}

#[cfg(target_os = "macos")]
pub fn ensure_input_monitoring_permission() -> bool {
    if objc2_core_graphics::CGPreflightListenEventAccess() {
        true
    } else {
        objc2_core_graphics::CGRequestListenEventAccess()
    }
}

#[cfg(not(target_os = "macos"))]
pub fn ensure_input_monitoring_permission() -> bool {
    true
}

/// 阻塞运行全局活动监听；返回即代表监听已停止。
///
/// macOS 在事件 tap 创建成功后通过 `ready` 发送 `true`、创建失败发送
/// `false`，让调用方以真实结果修正预检留下的提示；其余平台没有就绪
/// 信号，`ready` 会被直接丢弃。
pub fn listen_global_activity(
    callback: impl FnMut(Event) + 'static,
    ready: std::sync::mpsc::Sender<bool>,
) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    return macos_impl::listen(callback, ready);

    #[cfg(not(target_os = "macos"))]
    {
        drop(ready);
        rdev::listen(callback).map_err(|error| format!("{error:?}"))
    }
}

#[cfg(target_os = "macos")]
mod macos_impl {
    use super::{activity_event_mask, Event, TapEvent, TapEventKind};
    use objc2_core_foundation::{kCFRunLoopCommonModes, CFMachPort, CFRunLoop};
    use objc2_core_graphics::{
        CGEvent, CGEventField, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
        CGEventTapProxy, CGEventType,
    };
    use std::ffi::c_void;
    use std::ptr::NonNull;

    /// 回调与 tap 指针，通过 `user_info` 传给 `CGEventTapCreate`。
    struct TapContext {
        callback: Box<dyn FnMut(Event)>,
        tap: *const CFMachPort,
    }

    pub fn listen(
        callback: impl FnMut(Event) + 'static,
        ready: std::sync::mpsc::Sender<bool>,
    ) -> Result<(), String> {
        // 回调与监听线程同生命周期，context 泄漏给系统持有。
        let ctx: &'static mut TapContext = Box::leak(Box::new(TapContext {
            callback: Box::new(callback),
            tap: std::ptr::null(),
        }));
        unsafe {
            let tap = match CGEvent::tap_create(
                CGEventTapLocation::HIDEventTap,
                CGEventTapPlacement::HeadInsertEventTap,
                CGEventTapOptions::ListenOnly,
                activity_event_mask(),
                Some(tap_callback),
                (ctx as *mut TapContext).cast::<c_void>(),
            ) {
                Some(tap) => {
                    let _ = ready.send(true);
                    tap
                }
                None => {
                    let _ = ready.send(false);
                    return Err("CGEventTapCreate 失败，请检查“输入监控”权限".to_string());
                }
            };
            // tap 默认禁用，回调在 CGEventTapEnable 之后才会触发，
            // 此时写入指针不存在竞争。
            ctx.tap = std::ptr::from_ref(&*tap);

            let source = CFMachPort::new_run_loop_source(None, Some(&tap), 0)
                .ok_or_else(|| "CFMachPortCreateRunLoopSource 失败".to_string())?;
            let run_loop =
                CFRunLoop::current().ok_or_else(|| "CFRunLoopGetCurrent 失败".to_string())?;
            run_loop.add_source(Some(&source), kCFRunLoopCommonModes);
            CGEvent::tap_enable(&tap, true);
            CFRunLoop::run();
        }
        Ok(())
    }

    unsafe extern "C-unwind" fn tap_callback(
        _proxy: CGEventTapProxy,
        cg_event_type: CGEventType,
        event: NonNull<CGEvent>,
        user_info: *mut c_void,
    ) -> *mut CGEvent {
        let ctx: &mut TapContext = &mut *user_info.cast::<TapContext>();
        // 高负载下 macOS 可能暂时禁用 tap，不重新启用会让监听静默失效。
        if cg_event_type == CGEventType::TapDisabledByTimeout && !ctx.tap.is_null() {
            CGEvent::tap_enable(&*ctx.tap, true);
        }
        if let Some(kind) = TapEventKind::from_raw(cg_event_type.0) {
            let event_ref: &CGEvent = event.as_ref();
            let tap_event = match kind {
                TapEventKind::MouseMoved
                | TapEventKind::LeftMouseDragged
                | TapEventKind::RightMouseDragged => {
                    let point = CGEvent::location(Some(event_ref));
                    TapEvent::moved(kind, point.x, point.y)
                }
                TapEventKind::KeyDown | TapEventKind::KeyUp | TapEventKind::FlagsChanged => {
                    let code = CGEvent::integer_value_field(
                        Some(event_ref),
                        CGEventField::KeyboardEventKeycode,
                    );
                    TapEvent::key(kind, code as u16)
                }
                TapEventKind::ScrollWheel => {
                    let delta_y = CGEvent::integer_value_field(
                        Some(event_ref),
                        CGEventField::ScrollWheelEventPointDeltaAxis1,
                    );
                    let delta_x = CGEvent::integer_value_field(
                        Some(event_ref),
                        CGEventField::ScrollWheelEventPointDeltaAxis2,
                    );
                    TapEvent::wheel(kind, delta_x, delta_y)
                }
                TapEventKind::LeftMouseDown
                | TapEventKind::LeftMouseUp
                | TapEventKind::RightMouseDown
                | TapEventKind::RightMouseUp => TapEvent::button(kind),
            };
            (ctx.callback)(tap_event.into_rdev_event());
        }
        // 只读 tap：原样放行事件。
        event.as_ptr()
    }
}

#[cfg(test)]
mod tests {
    use super::{activity_event_mask, TapEvent, TapEventKind};
    use rdev::{Button, EventType, Key};

    /// 掩码与 rdev 在 macOS 的 kCGEventMaskForAllEvents 完全一致。
    #[test]
    fn activity_mask_matches_rdev_macos_mask() {
        let rdev_mask = (1 << 1)
            + (1 << 2)
            + (1 << 3)
            + (1 << 4)
            + (1 << 5)
            + (1 << 6)
            + (1 << 7)
            + (1 << 10)
            + (1 << 11)
            + (1 << 12)
            + (1 << 22);
        assert_eq!(activity_event_mask(), rdev_mask);
    }

    #[test]
    fn every_tracked_kind_round_trips_through_its_raw_value() {
        for kind in TapEventKind::ALL {
            assert_ne!(activity_event_mask() & (1 << kind.raw_value()), 0);
            assert_eq!(TapEventKind::from_raw(kind.raw_value()), Some(kind));
        }
    }

    /// 系统内部事件（tap 被禁用等）绝不能被当成用户活动。
    #[test]
    fn internal_tap_events_are_not_activity() {
        assert!(TapEventKind::from_raw(0).is_none()); // kCGEventNull
        assert!(TapEventKind::from_raw(0xFFFF_FFFE).is_none()); // TapDisabledByTimeout
        assert!(TapEventKind::from_raw(0xFFFF_FFFF).is_none()); // TapDisabledByUserInput
    }

    #[test]
    fn tap_events_map_to_expected_rdev_activity() {
        assert!(matches!(
            TapEvent::button(TapEventKind::LeftMouseDown)
                .into_rdev_event()
                .event_type,
            EventType::ButtonPress(Button::Left)
        ));
        assert!(matches!(
            TapEvent::button(TapEventKind::RightMouseUp)
                .into_rdev_event()
                .event_type,
            EventType::ButtonRelease(Button::Right)
        ));
        assert!(matches!(
            TapEvent::moved(TapEventKind::MouseMoved, 1.5, 2.5)
                .into_rdev_event()
                .event_type,
            EventType::MouseMove { x: 1.5, y: 2.5 }
        ));
        // 拖拽按移动处理：拖拽本身就是用户操作。
        assert!(matches!(
            TapEvent::moved(TapEventKind::LeftMouseDragged, 3.0, 4.0)
                .into_rdev_event()
                .event_type,
            EventType::MouseMove { x: 3.0, y: 4.0 }
        ));
        assert!(matches!(
            TapEvent::key(TapEventKind::KeyDown, 0x12)
                .into_rdev_event()
                .event_type,
            EventType::KeyPress(Key::Unknown(0x12))
        ));
        // 修饰键通过 FlagsChanged 到达，同样视为按键活动。
        assert!(matches!(
            TapEvent::key(TapEventKind::FlagsChanged, 0x3B)
                .into_rdev_event()
                .event_type,
            EventType::KeyPress(Key::Unknown(0x3B))
        ));
        assert!(matches!(
            TapEvent::key(TapEventKind::KeyUp, 0x12)
                .into_rdev_event()
                .event_type,
            EventType::KeyRelease(Key::Unknown(0x12))
        ));
        assert!(matches!(
            TapEvent::wheel(TapEventKind::ScrollWheel, 3, 4)
                .into_rdev_event()
                .event_type,
            EventType::Wheel {
                delta_x: 3,
                delta_y: 4
            }
        ));
    }
}
