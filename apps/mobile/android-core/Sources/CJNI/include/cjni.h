// The JNI calls the Swift glue makes, as small C functions: Swift can't call JNI's variadic functions, and the JDK's
// and the Android NDK's jni.h spell a few types differently.
#ifndef FLEETLAYER_CJNI_H
#define FLEETLAYER_CJNI_H

#include <jni.h>
#include <stddef.h>

static inline jsize fl_length(JNIEnv *env, jbyteArray array) {
  return array ? (*env)->GetArrayLength(env, array) : 0;
}

static inline void fl_read(JNIEnv *env, jbyteArray array, void *out, jsize count) {
  (*env)->GetByteArrayRegion(env, array, 0, count, (jbyte *)out);
}

static inline jbyteArray fl_bytes(JNIEnv *env, const void *bytes, jsize count) {
  jbyteArray array = (*env)->NewByteArray(env, count);
  if (array && count > 0) (*env)->SetByteArrayRegion(env, array, 0, count, (const jbyte *)bytes);
  return array;
}

static inline JavaVM *fl_vm(JNIEnv *env) {
  JavaVM *vm = NULL;
  (*env)->GetJavaVM(env, &vm);
  return vm;
}

static inline jobject fl_global(JNIEnv *env, jobject object) {
  return (*env)->NewGlobalRef(env, object);
}

static inline jmethodID fl_method(JNIEnv *env, jobject object, const char *name, const char *signature) {
  jclass type = (*env)->GetObjectClass(env, object);
  jmethodID method = (*env)->GetMethodID(env, type, name, signature);
  (*env)->DeleteLocalRef(env, type);
  return method;
}

// Calls a `(long, byte[], byte[]) -> void` method of `host` from any thread (Swift's own threads aren't the JVM's:
// the thread is attached for the call and detached after it). `second` may be NULL with a count of -1.
static inline void fl_host_call(JavaVM *vm, jobject host, jmethodID method, jlong id, const void *first,
                                jsize first_count, const void *second, jsize second_count) {
  JNIEnv *env = NULL;
  int attached = 0;
  if ((*vm)->GetEnv(vm, (void **)&env, JNI_VERSION_1_6) != JNI_OK) {
#ifdef __ANDROID__
    if ((*vm)->AttachCurrentThread(vm, &env, NULL) != JNI_OK) return;
#else
    if ((*vm)->AttachCurrentThread(vm, (void **)&env, NULL) != JNI_OK) return;
#endif
    attached = 1;
  }
  jbyteArray a = fl_bytes(env, first, first_count);
  jbyteArray b = second_count >= 0 ? fl_bytes(env, second, second_count) : NULL;
  (*env)->CallVoidMethod(env, host, method, id, a, b);
  if ((*env)->ExceptionCheck(env)) {
    (*env)->ExceptionDescribe(env);
    (*env)->ExceptionClear(env);
  }
  if (a) (*env)->DeleteLocalRef(env, a);
  if (b) (*env)->DeleteLocalRef(env, b);
  if (attached) (*vm)->DetachCurrentThread(vm);
}

#endif
