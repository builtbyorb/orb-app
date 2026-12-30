#include <jni.h>
#include "_cgo_export.h"

JNIEXPORT void JNICALL Java_io_github_builtbyorb_orb_OrbActivity_defaultLink(
        JNIEnv *env, jclass activity, jstring info) {
    (void)activity;
    const char *text = (*env)->GetStringUTFChars(env, info, NULL);
    if (text != NULL) {
        OrbLink((char *)text);
        (*env)->ReleaseStringUTFChars(env, info, text);
    }
}

JNIEXPORT void JNICALL Java_io_github_builtbyorb_orb_OrbActivity_appInBackground(
        JNIEnv *env, jclass activity, jboolean background) {
    (void)env; (void)activity;
    OrbAppActivity(background ? 1 : 0);
}

JNIEXPORT void JNICALL Java_io_github_builtbyorb_orb_OrbActivity_enableTurnWatch(
        JNIEnv *env, jclass activity, jboolean enabled) {
    (void)env; (void)activity;
    OrbEnableTurnWatch(enabled ? 1 : 0);
}

JNIEXPORT jint JNICALL Java_io_github_builtbyorb_orb_OrbActivity_checkFinishedTurns(
        JNIEnv *env, jclass activity) {
    (void)env; (void)activity;
    return OrbCheckFinishedTurns();
}
