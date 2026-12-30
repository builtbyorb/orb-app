use eframe::egui::{Context, Rect};
use jni::{
    jni_sig, jni_str,
    objects::{JObject, JString},
};
use std::sync::Mutex;
use winit::platform::android::activity::AndroidApp;

static REPAINT: Mutex<Option<Context>> = Mutex::new(None);

pub fn install(ctx: &Context) {
    if let Ok(mut current) = REPAINT.lock() {
        *current = Some(ctx.clone());
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_builtbyorb_orb_OrbActivity_composerChanged(
    _: jni::sys::JNIEnv,
    _: jni::sys::jclass,
) {
    if let Ok(current) = REPAINT.lock()
        && let Some(ctx) = current.as_ref()
    {
        ctx.request_repaint();
    }
}

#[derive(Default)]
pub struct NativeComposer {
    shown: Option<(String, [i32; 5])>,
    text: String,
    hint: String,
    covered: bool,
    text_height: i32,
}

impl NativeComposer {
    pub fn take_edit(
        &mut self,
        activity: &AndroidApp,
    ) -> jni::errors::Result<Option<(String, String)>> {
        let vm = unsafe { jni::JavaVM::from_raw(activity.vm_as_ptr().cast()) };
        let raw = activity.activity_as_ptr() as jni::sys::jobject;
        let (edit, height) = vm.attach_current_thread(|env| {
            let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
            let height = env
                .call_method(
                    &activity,
                    jni_str!("orbComposerTextHeight"),
                    jni_sig!("()I"),
                    &[],
                )?
                .i()?;
            let value = env
                .call_method(
                    activity,
                    jni_str!("takeOrbComposerEdit"),
                    jni_sig!("()Ljava/lang/String;"),
                    &[],
                )?
                .l()?;
            if value.is_null() {
                return Ok::<_, jni::errors::Error>((None, height));
            }
            let payload = env.cast_local::<JString>(value)?.try_to_string(env)?;
            let edit = payload
                .split_once('\n')
                .map(|(key, text)| (key.to_owned(), text.to_owned()));
            Ok((edit, height))
        })?;
        self.text_height = height;
        if let Some((key, text)) = &edit
            && self.shown.as_ref().is_some_and(|(shown, _)| shown == key)
        {
            self.text.clone_from(text);
        }
        Ok(edit)
    }

    pub fn take_attachments(&self, activity: &AndroidApp) -> jni::errors::Result<Option<String>> {
        let vm = unsafe { jni::JavaVM::from_raw(activity.vm_as_ptr().cast()) };
        let raw = activity.activity_as_ptr() as jni::sys::jobject;
        vm.attach_current_thread(|env| {
            let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
            let value = env
                .call_method(
                    activity,
                    jni_str!("takeOrbAttachments"),
                    jni_sig!("()Ljava/lang/String;"),
                    &[],
                )?
                .l()?;
            if value.is_null() {
                return Ok(None);
            }
            env.cast_local::<JString>(value)?
                .try_to_string(env)
                .map(Some)
        })
    }

    pub fn take_hint_action(&self, activity: &AndroidApp) -> jni::errors::Result<Option<String>> {
        let vm = unsafe { jni::JavaVM::from_raw(activity.vm_as_ptr().cast()) };
        let raw = activity.activity_as_ptr() as jni::sys::jobject;
        vm.attach_current_thread(|env| {
            let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
            let value = env
                .call_method(
                    activity,
                    jni_str!("takeOrbHintAction"),
                    jni_sig!("()Ljava/lang/String;"),
                    &[],
                )?
                .l()?;
            if value.is_null() {
                return Ok(None);
            }
            env.cast_local::<JString>(value)?
                .try_to_string(env)
                .map(Some)
        })
    }

    pub fn text_height(&self, key: &str, pixels_per_point: f32) -> f32 {
        if self.shown.as_ref().is_some_and(|(shown, _)| shown == key) {
            self.text_height as f32 / pixels_per_point
        } else {
            0.0
        }
    }

    pub fn show(
        &mut self,
        activity: &AndroidApp,
        key: &str,
        text: &str,
        hint: &str,
        rect: Rect,
        scale: f32,
        font_size: f32,
        pick_files: bool,
        covered: bool,
    ) -> jni::errors::Result<()> {
        let px = |value: f32| (value * scale).round() as i32;
        let bounds = [
            px(rect.left()),
            px(rect.top()),
            px(rect.width()),
            px(rect.height()),
            px(font_size),
        ];
        let geometry = self
            .shown
            .as_ref()
            .is_none_or(|(id, old)| id != key || *old != bounds);
        let update = geometry || self.text != text || self.hint != hint || self.covered != covered;
        if !update && !pick_files {
            return Ok(());
        }
        let vm = unsafe { jni::JavaVM::from_raw(activity.vm_as_ptr().cast()) };
        let raw = activity.activity_as_ptr() as jni::sys::jobject;
        vm.attach_current_thread(|env| {
            let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
            let key = env.new_string(key)?;
            if update {
                let previous = env.new_string(&self.text)?;
                let text = env.new_string(text)?;
                let hint = env.new_string(hint)?;
                env.call_method(
                    &activity,
                    jni_str!("showOrbComposer"),
                    jni_sig!("(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;IIIIIZ)V"),
                    &[
                        (&key).into(),
                        (&previous).into(),
                        (&text).into(),
                        (&hint).into(),
                        bounds[0].into(),
                        bounds[1].into(),
                        bounds[2].into(),
                        bounds[3].into(),
                        bounds[4].into(),
                        covered.into(),
                    ],
                )?
                .v()?;
            }
            if pick_files {
                env.call_method(
                    activity,
                    jni_str!("pickOrbAttachments"),
                    jni_sig!("(Ljava/lang/String;)V"),
                    &[(&key).into()],
                )?
                .v()?;
            }
            Ok::<_, jni::errors::Error>(())
        })?;
        self.shown = Some((key.to_owned(), bounds));
        self.text = text.to_owned();
        self.hint = hint.to_owned();
        self.covered = covered;
        Ok(())
    }

    pub fn hide(&mut self, activity: &AndroidApp) -> jni::errors::Result<()> {
        if self.shown.take().is_none() {
            return Ok(());
        }
        let vm = unsafe { jni::JavaVM::from_raw(activity.vm_as_ptr().cast()) };
        let raw = activity.activity_as_ptr() as jni::sys::jobject;
        vm.attach_current_thread(|env| {
            let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
            env.call_method(activity, jni_str!("hideOrbComposer"), jni_sig!("()V"), &[])?
                .v()
        })
    }
}
