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
