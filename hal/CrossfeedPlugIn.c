// Crossfeed virtual output device (macOS AudioServerPlugIn).
//
// Registers a "Crossfeed" output device in the macOS HAL. Whatever apps play
// to it (the final mix, once per IO cycle) is streamed over a localhost UDP
// socket to the Crossfeed app, which sends it to every device in sync.
//
// The device reports Crossfeed's end-to-end delay as its output latency, so
// video players hold their picture back by the same amount (lip sync, the
// AirPlay model). The app sends that value back on the same socket.
//
// Object model (after Apple's NullAudio sample): plug-in (1) → device (2) →
// one output stream (3). No volume controls. Install with install.sh.

#include <CoreAudio/AudioServerPlugIn.h>
#include <CoreAudio/AudioHardwareBase.h>
#include <CoreFoundation/CoreFoundation.h>
#include <mach/mach_time.h>
#include <pthread.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include <sys/socket.h>
#include <sys/uio.h>
#include <netinet/in.h>
#include <arpa/inet.h>
#include <unistd.h>

// ===================================================================
#pragma mark - Constants and state

// Localhost endpoint the Crossfeed "HAL source" listens on.
#define kCrossfeedPort 47801
#define kPacketMagic 0x4C484658  // "XFHL" little-endian: audio, driver → app
// Control datagram from the app back to the driver, on the same socket:
// magic(4) | latency_frames(4). The app resends it every second.
#define kControlMagic 0x43484658 // "XFHC" little-endian
// No control datagram for this long → Crossfeed stopped; report 0 again.
#define kControlStaleSeconds 5
// Ignore changes smaller than this (5 ms) so players are not told to
// re-sync for jitter. Crossfeed moves its delay in 10 ms steps.
#define kLatencyMinChangeFrames 240
// Sample frames between two zero timestamps (the HAL's clock ticks).
#define kZeroTimeStampPeriod 16384
#define kSampleRate 48000.0
#define kChannels 2
#define kMaxFramesPerPacket 4096

enum {
    kObjectID_PlugIn = kAudioObjectPlugInObject, // 1
    kObjectID_Device = 2,
    kObjectID_Stream = 3,
};

#define kDeviceUID "Crossfeed.DeviceUID"
#define kModelUID "Crossfeed.ModelUID"
#define kName "Crossfeed"
#define kManufacturer "Crossfeed"

static AudioServerPlugInHostRef gHost = NULL;
static pthread_mutex_t gMutex = PTHREAD_MUTEX_INITIALIZER;
static UInt32 gRefCount = 0;

static UInt32 gIORunning = 0;            // StartIO count
static UInt64 gAnchorHostTime = 0;
static UInt64 gZeroTimeCycles = 0;
static Float64 gHostTicksPerFrame = 0.0;
static mach_timebase_info_data_t gTimebase;

// End-to-end delay Crossfeed adds between this device and the speakers, in
// frames. Reported as the device's output latency. Written by the control
// thread, read by the HAL.
static volatile UInt32 gLatencyFrames = 0;
static volatile UInt64 gLastControlHostTime = 0;

static int gSocket = -1;

static AudioStreamBasicDescription Format(void) {
    AudioStreamBasicDescription f;
    memset(&f, 0, sizeof(f));
    f.mSampleRate = kSampleRate;
    f.mFormatID = kAudioFormatLinearPCM;
    f.mFormatFlags = kAudioFormatFlagIsFloat | kAudioFormatFlagsNativeEndian | kAudioFormatFlagIsPacked;
    f.mBytesPerPacket = 4 * kChannels;
    f.mFramesPerPacket = 1;
    f.mBytesPerFrame = 4 * kChannels;
    f.mChannelsPerFrame = kChannels;
    f.mBitsPerChannel = 32;
    return f;
}

// ===================================================================
#pragma mark - Forward declarations

static HRESULT QueryInterface(void* inDriver, REFIID inUUID, LPVOID* outInterface);
static ULONG AddRef(void* inDriver);
static ULONG Release(void* inDriver);
static OSStatus Initialize(AudioServerPlugInDriverRef inDriver, AudioServerPlugInHostRef inHost);
static OSStatus CreateDevice(AudioServerPlugInDriverRef d, CFDictionaryRef desc, const AudioServerPlugInClientInfo* ci, AudioObjectID* outID);
static OSStatus DestroyDevice(AudioServerPlugInDriverRef d, AudioObjectID id);
static OSStatus AddDeviceClient(AudioServerPlugInDriverRef d, AudioObjectID id, const AudioServerPlugInClientInfo* ci);
static OSStatus RemoveDeviceClient(AudioServerPlugInDriverRef d, AudioObjectID id, const AudioServerPlugInClientInfo* ci);
static OSStatus PerformDeviceConfigurationChange(AudioServerPlugInDriverRef d, AudioObjectID id, UInt64 action, void* info);
static OSStatus AbortDeviceConfigurationChange(AudioServerPlugInDriverRef d, AudioObjectID id, UInt64 action, void* info);
static Boolean HasProperty(AudioServerPlugInDriverRef d, AudioObjectID id, pid_t pid, const AudioObjectPropertyAddress* a);
static OSStatus IsPropertySettable(AudioServerPlugInDriverRef d, AudioObjectID id, pid_t pid, const AudioObjectPropertyAddress* a, Boolean* out);
static OSStatus GetPropertyDataSize(AudioServerPlugInDriverRef d, AudioObjectID id, pid_t pid, const AudioObjectPropertyAddress* a, UInt32 qs, const void* q, UInt32* out);
static OSStatus GetPropertyData(AudioServerPlugInDriverRef d, AudioObjectID id, pid_t pid, const AudioObjectPropertyAddress* a, UInt32 qs, const void* q, UInt32 inSize, UInt32* outSize, void* out);
static OSStatus SetPropertyData(AudioServerPlugInDriverRef d, AudioObjectID id, pid_t pid, const AudioObjectPropertyAddress* a, UInt32 qs, const void* q, UInt32 inSize, const void* in);
static OSStatus StartIO(AudioServerPlugInDriverRef d, AudioObjectID id, UInt32 client);
static OSStatus StopIO(AudioServerPlugInDriverRef d, AudioObjectID id, UInt32 client);
static OSStatus GetZeroTimeStamp(AudioServerPlugInDriverRef d, AudioObjectID id, UInt32 client, Float64* st, UInt64* ht, UInt64* seed);
static OSStatus WillDoIOOperation(AudioServerPlugInDriverRef d, AudioObjectID id, UInt32 client, UInt32 op, Boolean* willDo, Boolean* inPlace);
static OSStatus BeginIOOperation(AudioServerPlugInDriverRef d, AudioObjectID id, UInt32 client, UInt32 op, UInt32 frames, const AudioServerPlugInIOCycleInfo* ci);
static OSStatus DoIOOperation(AudioServerPlugInDriverRef d, AudioObjectID id, AudioObjectID stream, UInt32 client, UInt32 op, UInt32 frames, const AudioServerPlugInIOCycleInfo* ci, void* main, void* secondary);
static OSStatus EndIOOperation(AudioServerPlugInDriverRef d, AudioObjectID id, UInt32 client, UInt32 op, UInt32 frames, const AudioServerPlugInIOCycleInfo* ci);

static AudioServerPlugInDriverInterface gInterface = {
    NULL,
    QueryInterface, AddRef, Release,
    Initialize,
    CreateDevice, DestroyDevice,
    AddDeviceClient, RemoveDeviceClient,
    PerformDeviceConfigurationChange, AbortDeviceConfigurationChange,
    HasProperty, IsPropertySettable, GetPropertyDataSize, GetPropertyData, SetPropertyData,
    StartIO, StopIO,
    GetZeroTimeStamp, WillDoIOOperation, BeginIOOperation, DoIOOperation, EndIOOperation,
};
static AudioServerPlugInDriverInterface* gInterfacePtr = &gInterface;
static AudioServerPlugInDriverRef gDriverRef = &gInterfacePtr;

// ===================================================================
#pragma mark - Factory and COM plumbing

void* AudioServerPlugInMain(CFAllocatorRef allocator, CFUUIDRef requestedTypeUUID);
void* AudioServerPlugInMain(CFAllocatorRef allocator, CFUUIDRef requestedTypeUUID) {
    (void)allocator;
    if (CFEqual(requestedTypeUUID, kAudioServerPlugInTypeUUID)) {
        return gDriverRef;
    }
    return NULL;
}

static HRESULT QueryInterface(void* inDriver, REFIID inUUID, LPVOID* outInterface) {
    if (inDriver != gDriverRef || outInterface == NULL) return kAudioHardwareBadObjectError;
    CFUUIDRef requested = CFUUIDCreateFromUUIDBytes(NULL, inUUID);
    HRESULT r = E_NOINTERFACE;
    if (CFEqual(requested, IUnknownUUID) || CFEqual(requested, kAudioServerPlugInDriverInterfaceUUID)) {
        pthread_mutex_lock(&gMutex);
        gRefCount++;
        pthread_mutex_unlock(&gMutex);
        *outInterface = gDriverRef;
        r = S_OK;
    }
    CFRelease(requested);
    return r;
}

static ULONG AddRef(void* inDriver) {
    if (inDriver != gDriverRef) return 0;
    pthread_mutex_lock(&gMutex);
    ULONG r = ++gRefCount;
    pthread_mutex_unlock(&gMutex);
    return r;
}

static ULONG Release(void* inDriver) {
    if (inDriver != gDriverRef) return 0;
    pthread_mutex_lock(&gMutex);
    if (gRefCount > 0) gRefCount--;
    ULONG r = gRefCount;
    pthread_mutex_unlock(&gMutex);
    return r;
}

// ===================================================================
#pragma mark - Latency control

static UInt64 HostSeconds(UInt64 seconds) {
    return seconds * 1000000000ull * gTimebase.denom / gTimebase.numer;
}

static void SetLatencyFrames(UInt32 frames) {
    UInt32 cur = gLatencyFrames;
    UInt32 diff = frames > cur ? frames - cur : cur - frames;
    // Always pass a change to or from 0 (start / stop), filter the rest.
    if (diff == 0 || (diff < kLatencyMinChangeFrames && frames != 0 && cur != 0)) return;
    gLatencyFrames = frames;
    if (gHost != NULL) {
        AudioObjectPropertyAddress addr[2] = {
            { kAudioDevicePropertyLatency, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain },
            { kAudioDevicePropertyLatency, kAudioObjectPropertyScopeOutput, kAudioObjectPropertyElementMain },
        };
        gHost->PropertiesChanged(gHost, kObjectID_Device, 2, addr);
    }
}

// Reads control datagrams the app sends back on the capture socket. The
// socket is connected to the app's port, so only it can reach us here.
static void* ControlThread(void* arg) {
    (void)arg;
    UInt8 buf[64];
    for (;;) {
        ssize_t n = recv(gSocket, buf, sizeof(buf), 0);
        if (n >= 8) {
            UInt32 magic, frames;
            memcpy(&magic, buf, 4);
            memcpy(&frames, buf + 4, 4);
            if (magic == kControlMagic) {
                if (frames > 48000 * 5) frames = 48000 * 5; // sanity cap: 5 s
                gLastControlHostTime = mach_absolute_time();
                SetLatencyFrames(frames);
            }
        } else if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            // Quiet second: say hello so the app learns our address (and
            // can send the latency) before any app plays to the device.
            UInt32 hello = kControlMagic;
            send(gSocket, &hello, sizeof(hello), 0);
        } else if (n < 0 && errno != EINTR) {
            // ECONNREFUSED while the app is not listening: back off.
            usleep(500 * 1000);
        }
        if (gLatencyFrames != 0 && mach_absolute_time() - gLastControlHostTime > HostSeconds(kControlStaleSeconds)) {
            SetLatencyFrames(0);
        }
    }
    return NULL;
}

// ===================================================================
#pragma mark - Basic operations

static OSStatus Initialize(AudioServerPlugInDriverRef inDriver, AudioServerPlugInHostRef inHost) {
    if (inDriver != gDriverRef) return kAudioHardwareBadObjectError;
    gHost = inHost;
    mach_timebase_info(&gTimebase);
    gHostTicksPerFrame = (1e9 / kSampleRate) * (Float64)gTimebase.denom / (Float64)gTimebase.numer;

    // Stream the mix to the app on localhost. A send() to a connected
    // loopback socket does not block in practice; a dropped datagram is
    // recovered downstream.
    gSocket = socket(AF_INET, SOCK_DGRAM, 0);
    if (gSocket >= 0) {
        int snd = 1 << 20;
        setsockopt(gSocket, SOL_SOCKET, SO_SNDBUF, &snd, sizeof(snd));
        struct sockaddr_in addr;
        memset(&addr, 0, sizeof(addr));
        addr.sin_family = AF_INET;
        addr.sin_port = htons(kCrossfeedPort);
        inet_pton(AF_INET, "127.0.0.1", &addr.sin_addr);
        connect(gSocket, (struct sockaddr*)&addr, sizeof(addr));
        // recv() in the control thread wakes at least once a second.
        struct timeval tv = { .tv_sec = 1, .tv_usec = 0 };
        setsockopt(gSocket, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));
        pthread_t th;
        if (pthread_create(&th, NULL, ControlThread, NULL) == 0) pthread_detach(th);
    }
    return noErr;
}

static OSStatus CreateDevice(AudioServerPlugInDriverRef d, CFDictionaryRef desc, const AudioServerPlugInClientInfo* ci, AudioObjectID* outID) {
    (void)d; (void)desc; (void)ci; (void)outID;
    return kAudioHardwareUnsupportedOperationError;
}
static OSStatus DestroyDevice(AudioServerPlugInDriverRef d, AudioObjectID id) {
    (void)d; (void)id;
    return kAudioHardwareUnsupportedOperationError;
}
static OSStatus AddDeviceClient(AudioServerPlugInDriverRef d, AudioObjectID id, const AudioServerPlugInClientInfo* ci) {
    (void)d; (void)id; (void)ci;
    return noErr;
}
static OSStatus RemoveDeviceClient(AudioServerPlugInDriverRef d, AudioObjectID id, const AudioServerPlugInClientInfo* ci) {
    (void)d; (void)id; (void)ci;
    return noErr;
}
static OSStatus PerformDeviceConfigurationChange(AudioServerPlugInDriverRef d, AudioObjectID id, UInt64 action, void* info) {
    (void)d; (void)id; (void)action; (void)info;
    return noErr;
}
static OSStatus AbortDeviceConfigurationChange(AudioServerPlugInDriverRef d, AudioObjectID id, UInt64 action, void* info) {
    (void)d; (void)id; (void)action; (void)info;
    return noErr;
}

// ===================================================================
#pragma mark - Properties

static Boolean HasProperty(AudioServerPlugInDriverRef d, AudioObjectID id, pid_t pid, const AudioObjectPropertyAddress* a) {
    (void)d; (void)pid;
    switch (id) {
        case kObjectID_PlugIn:
            switch (a->mSelector) {
                case kAudioObjectPropertyBaseClass:
                case kAudioObjectPropertyClass:
                case kAudioObjectPropertyOwner:
                case kAudioObjectPropertyManufacturer:
                case kAudioObjectPropertyOwnedObjects:
                case kAudioPlugInPropertyDeviceList:
                case kAudioPlugInPropertyTranslateUIDToDevice:
                case kAudioPlugInPropertyResourceBundle:
                    return true;
            }
            return false;
        case kObjectID_Device:
            switch (a->mSelector) {
                case kAudioObjectPropertyBaseClass:
                case kAudioObjectPropertyClass:
                case kAudioObjectPropertyOwner:
                case kAudioObjectPropertyName:
                case kAudioObjectPropertyManufacturer:
                case kAudioObjectPropertyOwnedObjects:
                case kAudioDevicePropertyDeviceUID:
                case kAudioDevicePropertyModelUID:
                case kAudioDevicePropertyTransportType:
                case kAudioDevicePropertyRelatedDevices:
                case kAudioDevicePropertyClockDomain:
                case kAudioDevicePropertyDeviceIsAlive:
                case kAudioDevicePropertyDeviceIsRunning:
                case kAudioDevicePropertyDeviceCanBeDefaultDevice:
                case kAudioDevicePropertyDeviceCanBeDefaultSystemDevice:
                case kAudioDevicePropertyLatency:
                case kAudioDevicePropertyStreams:
                case kAudioObjectPropertyControlList:
                case kAudioDevicePropertySafetyOffset:
                case kAudioDevicePropertyNominalSampleRate:
                case kAudioDevicePropertyAvailableNominalSampleRates:
                case kAudioDevicePropertyIsHidden:
                case kAudioDevicePropertyZeroTimeStampPeriod:
                case kAudioDevicePropertyPreferredChannelsForStereo:
                case kAudioDevicePropertyPreferredChannelLayout:
                    return true;
            }
            return false;
        case kObjectID_Stream:
            switch (a->mSelector) {
                case kAudioObjectPropertyBaseClass:
                case kAudioObjectPropertyClass:
                case kAudioObjectPropertyOwner:
                case kAudioObjectPropertyOwnedObjects:
                case kAudioStreamPropertyIsActive:
                case kAudioStreamPropertyDirection:
                case kAudioStreamPropertyTerminalType:
                case kAudioStreamPropertyStartingChannel:
                case kAudioStreamPropertyLatency:
                case kAudioStreamPropertyVirtualFormat:
                case kAudioStreamPropertyPhysicalFormat:
                case kAudioStreamPropertyAvailableVirtualFormats:
                case kAudioStreamPropertyAvailablePhysicalFormats:
                    return true;
            }
            return false;
    }
    return false;
}

static OSStatus IsPropertySettable(AudioServerPlugInDriverRef d, AudioObjectID id, pid_t pid, const AudioObjectPropertyAddress* a, Boolean* out) {
    if (!HasProperty(d, id, pid, a)) return kAudioHardwareUnknownPropertyError;
    // Fixed format: 48 kHz stereo float. Accept writes of the same value.
    *out = (id == kObjectID_Device && a->mSelector == kAudioDevicePropertyNominalSampleRate)
        || (id == kObjectID_Stream && (a->mSelector == kAudioStreamPropertyVirtualFormat
                                       || a->mSelector == kAudioStreamPropertyPhysicalFormat
                                       || a->mSelector == kAudioStreamPropertyIsActive));
    return noErr;
}

// Streams on the device in this scope (output only).
static UInt32 StreamCount(AudioObjectPropertyScope scope) {
    return scope == kAudioObjectPropertyScopeInput ? 0 : 1;
}

static OSStatus GetPropertyDataSize(AudioServerPlugInDriverRef d, AudioObjectID id, pid_t pid, const AudioObjectPropertyAddress* a, UInt32 qs, const void* q, UInt32* out) {
    (void)qs; (void)q;
    if (!HasProperty(d, id, pid, a)) return kAudioHardwareUnknownPropertyError;
    switch (a->mSelector) {
        case kAudioObjectPropertyBaseClass:
        case kAudioObjectPropertyClass:
        case kAudioObjectPropertyOwner:
        case kAudioPlugInPropertyTranslateUIDToDevice:
            *out = sizeof(AudioObjectID); return noErr;
        case kAudioObjectPropertyName:
        case kAudioObjectPropertyManufacturer:
        case kAudioDevicePropertyDeviceUID:
        case kAudioDevicePropertyModelUID:
        case kAudioPlugInPropertyResourceBundle:
            *out = sizeof(CFStringRef); return noErr;
        case kAudioObjectPropertyOwnedObjects:
            if (id == kObjectID_PlugIn) { *out = sizeof(AudioObjectID); return noErr; }
            if (id == kObjectID_Device) { *out = StreamCount(a->mScope) * sizeof(AudioObjectID); return noErr; }
            *out = 0; return noErr;
        case kAudioPlugInPropertyDeviceList:
        case kAudioDevicePropertyRelatedDevices:
            *out = sizeof(AudioObjectID); return noErr;
        case kAudioDevicePropertyStreams:
            *out = StreamCount(a->mScope) * sizeof(AudioObjectID); return noErr;
        case kAudioObjectPropertyControlList:
            *out = 0; return noErr;
        case kAudioDevicePropertyNominalSampleRate:
            *out = sizeof(Float64); return noErr;
        case kAudioDevicePropertyAvailableNominalSampleRates:
            *out = sizeof(AudioValueRange); return noErr;
        case kAudioDevicePropertyPreferredChannelsForStereo:
            *out = 2 * sizeof(UInt32); return noErr;
        case kAudioDevicePropertyPreferredChannelLayout:
            *out = (UInt32)(offsetof(AudioChannelLayout, mChannelDescriptions) + kChannels * sizeof(AudioChannelDescription)); return noErr;
        case kAudioStreamPropertyVirtualFormat:
        case kAudioStreamPropertyPhysicalFormat:
            *out = sizeof(AudioStreamBasicDescription); return noErr;
        case kAudioStreamPropertyAvailableVirtualFormats:
        case kAudioStreamPropertyAvailablePhysicalFormats:
            *out = sizeof(AudioStreamRangedDescription); return noErr;
        default:
            // Every remaining property is a UInt32 (latency, transport,
            // alive/running/hidden flags, direction, …).
            *out = sizeof(UInt32); return noErr;
    }
}

#define NEED(sz) do { if (inSize < (sz)) return kAudioHardwareBadPropertySizeError; *outSize = (sz); } while (0)
#define U32(v) do { NEED(sizeof(UInt32)); *(UInt32*)out = (v); return noErr; } while (0)
#define OBJ(v) do { NEED(sizeof(AudioObjectID)); *(AudioObjectID*)out = (v); return noErr; } while (0)
#define STR(s) do { NEED(sizeof(CFStringRef)); *(CFStringRef*)out = CFSTR(s); return noErr; } while (0)

static OSStatus GetPlugInProperty(const AudioObjectPropertyAddress* a, UInt32 qs, const void* q, UInt32 inSize, UInt32* outSize, void* out) {
    switch (a->mSelector) {
        case kAudioObjectPropertyBaseClass: OBJ(kAudioObjectClassID);
        case kAudioObjectPropertyClass: OBJ(kAudioPlugInClassID);
        case kAudioObjectPropertyOwner: OBJ(kAudioObjectUnknown);
        case kAudioObjectPropertyManufacturer: STR(kManufacturer);
        case kAudioObjectPropertyOwnedObjects:
        case kAudioPlugInPropertyDeviceList:
            if (inSize < sizeof(AudioObjectID)) { *outSize = 0; return noErr; }
            OBJ(kObjectID_Device);
        case kAudioPlugInPropertyTranslateUIDToDevice: {
            NEED(sizeof(AudioObjectID));
            AudioObjectID found = kAudioObjectUnknown;
            if (qs == sizeof(CFStringRef) && q != NULL) {
                CFStringRef uid = *(const CFStringRef*)q;
                if (uid != NULL && CFStringCompare(uid, CFSTR(kDeviceUID), 0) == kCFCompareEqualTo) found = kObjectID_Device;
            }
            *(AudioObjectID*)out = found;
            return noErr;
        }
        case kAudioPlugInPropertyResourceBundle: STR("");
    }
    return kAudioHardwareUnknownPropertyError;
}

static OSStatus GetDeviceProperty(const AudioObjectPropertyAddress* a, UInt32 inSize, UInt32* outSize, void* out) {
    switch (a->mSelector) {
        case kAudioObjectPropertyBaseClass: OBJ(kAudioObjectClassID);
        case kAudioObjectPropertyClass: OBJ(kAudioDeviceClassID);
        case kAudioObjectPropertyOwner: OBJ(kObjectID_PlugIn);
        case kAudioObjectPropertyName: STR(kName);
        case kAudioObjectPropertyManufacturer: STR(kManufacturer);
        case kAudioDevicePropertyDeviceUID: STR(kDeviceUID);
        case kAudioDevicePropertyModelUID: STR(kModelUID);
        case kAudioObjectPropertyOwnedObjects:
        case kAudioDevicePropertyStreams:
            if (StreamCount(a->mScope) == 0 || inSize < sizeof(AudioObjectID)) { *outSize = 0; return noErr; }
            OBJ(kObjectID_Stream);
        case kAudioObjectPropertyControlList:
            *outSize = 0; return noErr;
        case kAudioDevicePropertyRelatedDevices: OBJ(kObjectID_Device);
        case kAudioDevicePropertyTransportType: U32(kAudioDeviceTransportTypeVirtual);
        case kAudioDevicePropertyClockDomain: U32(0);
        case kAudioDevicePropertyDeviceIsAlive: U32(1);
        case kAudioDevicePropertyDeviceIsRunning: {
            pthread_mutex_lock(&gMutex);
            UInt32 running = gIORunning > 0;
            pthread_mutex_unlock(&gMutex);
            U32(running);
        }
        case kAudioDevicePropertyDeviceCanBeDefaultDevice: U32(1);
        case kAudioDevicePropertyDeviceCanBeDefaultSystemDevice: U32(1);
        // Only the output side carries Crossfeed's delay.
        case kAudioDevicePropertyLatency: U32(a->mScope == kAudioObjectPropertyScopeInput ? 0 : gLatencyFrames);
        case kAudioDevicePropertySafetyOffset: U32(0);
        case kAudioDevicePropertyIsHidden: U32(0);
        case kAudioDevicePropertyZeroTimeStampPeriod: U32(kZeroTimeStampPeriod);
        case kAudioDevicePropertyNominalSampleRate:
            NEED(sizeof(Float64)); *(Float64*)out = kSampleRate; return noErr;
        case kAudioDevicePropertyAvailableNominalSampleRates: {
            if (inSize < sizeof(AudioValueRange)) { *outSize = 0; return noErr; }
            NEED(sizeof(AudioValueRange));
            AudioValueRange r = { kSampleRate, kSampleRate };
            *(AudioValueRange*)out = r;
            return noErr;
        }
        case kAudioDevicePropertyPreferredChannelsForStereo: {
            NEED(2 * sizeof(UInt32));
            ((UInt32*)out)[0] = 1;
            ((UInt32*)out)[1] = 2;
            return noErr;
        }
        case kAudioDevicePropertyPreferredChannelLayout: {
            UInt32 sz = (UInt32)(offsetof(AudioChannelLayout, mChannelDescriptions) + kChannels * sizeof(AudioChannelDescription));
            NEED(sz);
            AudioChannelLayout* l = out;
            memset(l, 0, sz);
            l->mChannelLayoutTag = kAudioChannelLayoutTag_UseChannelDescriptions;
            l->mNumberChannelDescriptions = kChannels;
            l->mChannelDescriptions[0].mChannelLabel = kAudioChannelLabel_Left;
            l->mChannelDescriptions[1].mChannelLabel = kAudioChannelLabel_Right;
            return noErr;
        }
    }
    return kAudioHardwareUnknownPropertyError;
}

static OSStatus GetStreamProperty(const AudioObjectPropertyAddress* a, UInt32 inSize, UInt32* outSize, void* out) {
    switch (a->mSelector) {
        case kAudioObjectPropertyBaseClass: OBJ(kAudioObjectClassID);
        case kAudioObjectPropertyClass: OBJ(kAudioStreamClassID);
        case kAudioObjectPropertyOwner: OBJ(kObjectID_Device);
        case kAudioObjectPropertyOwnedObjects: *outSize = 0; return noErr;
        case kAudioStreamPropertyIsActive: U32(1);
        case kAudioStreamPropertyDirection: U32(0); // 0 = output
        case kAudioStreamPropertyTerminalType: U32(kAudioStreamTerminalTypeLine);
        case kAudioStreamPropertyStartingChannel: U32(1);
        // The delay is reported once, on the device; the stream adds none.
        case kAudioStreamPropertyLatency: U32(0);
        case kAudioStreamPropertyVirtualFormat:
        case kAudioStreamPropertyPhysicalFormat:
            NEED(sizeof(AudioStreamBasicDescription));
            *(AudioStreamBasicDescription*)out = Format();
            return noErr;
        case kAudioStreamPropertyAvailableVirtualFormats:
        case kAudioStreamPropertyAvailablePhysicalFormats: {
            if (inSize < sizeof(AudioStreamRangedDescription)) { *outSize = 0; return noErr; }
            NEED(sizeof(AudioStreamRangedDescription));
            AudioStreamRangedDescription* r = out;
            r->mFormat = Format();
            r->mSampleRateRange.mMinimum = kSampleRate;
            r->mSampleRateRange.mMaximum = kSampleRate;
            return noErr;
        }
    }
    return kAudioHardwareUnknownPropertyError;
}

static OSStatus GetPropertyData(AudioServerPlugInDriverRef d, AudioObjectID id, pid_t pid, const AudioObjectPropertyAddress* a, UInt32 qs, const void* q, UInt32 inSize, UInt32* outSize, void* out) {
    if (!HasProperty(d, id, pid, a)) return kAudioHardwareUnknownPropertyError;
    switch (id) {
        case kObjectID_PlugIn: return GetPlugInProperty(a, qs, q, inSize, outSize, out);
        case kObjectID_Device: return GetDeviceProperty(a, inSize, outSize, out);
        case kObjectID_Stream: return GetStreamProperty(a, inSize, outSize, out);
    }
    return kAudioHardwareBadObjectError;
}

static OSStatus SetPropertyData(AudioServerPlugInDriverRef d, AudioObjectID id, pid_t pid, const AudioObjectPropertyAddress* a, UInt32 qs, const void* q, UInt32 inSize, const void* in) {
    (void)qs; (void)q;
    if (!HasProperty(d, id, pid, a)) return kAudioHardwareUnknownPropertyError;
    switch (a->mSelector) {
        case kAudioDevicePropertyNominalSampleRate:
            if (inSize < sizeof(Float64)) return kAudioHardwareBadPropertySizeError;
            return *(const Float64*)in == kSampleRate ? noErr : kAudioDeviceUnsupportedFormatError;
        case kAudioStreamPropertyVirtualFormat:
        case kAudioStreamPropertyPhysicalFormat: {
            if (inSize < sizeof(AudioStreamBasicDescription)) return kAudioHardwareBadPropertySizeError;
            const AudioStreamBasicDescription* f = in;
            return (f->mSampleRate == kSampleRate && f->mChannelsPerFrame == kChannels && f->mFormatID == kAudioFormatLinearPCM)
                ? noErr : kAudioDeviceUnsupportedFormatError;
        }
        case kAudioStreamPropertyIsActive:
            return noErr;
    }
    return kAudioHardwareUnsupportedOperationError;
}

// ===================================================================
#pragma mark - IO

static void NotifyRunning(void) {
    if (gHost == NULL) return;
    AudioObjectPropertyAddress addr = { kAudioDevicePropertyDeviceIsRunning, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
    gHost->PropertiesChanged(gHost, kObjectID_Device, 1, &addr);
}

static OSStatus StartIO(AudioServerPlugInDriverRef d, AudioObjectID id, UInt32 client) {
    (void)d; (void)client;
    if (id != kObjectID_Device) return kAudioHardwareBadObjectError;
    pthread_mutex_lock(&gMutex);
    Boolean first = gIORunning == 0;
    if (first) {
        gAnchorHostTime = mach_absolute_time();
        gZeroTimeCycles = 0;
    }
    gIORunning++;
    pthread_mutex_unlock(&gMutex);
    if (first) NotifyRunning();
    return noErr;
}

static OSStatus StopIO(AudioServerPlugInDriverRef d, AudioObjectID id, UInt32 client) {
    (void)d; (void)client;
    if (id != kObjectID_Device) return kAudioHardwareBadObjectError;
    pthread_mutex_lock(&gMutex);
    Boolean last = gIORunning == 1;
    if (gIORunning > 0) gIORunning--;
    pthread_mutex_unlock(&gMutex);
    if (last) NotifyRunning();
    return noErr;
}

// Advance the clock one period at a time as host time passes it; the HAL
// interpolates in between (the scheme of Apple's NullAudio and BlackHole).
static OSStatus GetZeroTimeStamp(AudioServerPlugInDriverRef d, AudioObjectID id, UInt32 client, Float64* st, UInt64* ht, UInt64* seed) {
    (void)d; (void)id; (void)client;
    pthread_mutex_lock(&gMutex);
    Float64 ticksPerPeriod = gHostTicksPerFrame * kZeroTimeStampPeriod;
    UInt64 now = mach_absolute_time();
    while (gAnchorHostTime + (UInt64)((gZeroTimeCycles + 1) * ticksPerPeriod) <= now) {
        gZeroTimeCycles++;
    }
    *st = (Float64)(gZeroTimeCycles * kZeroTimeStampPeriod);
    *ht = gAnchorHostTime + (UInt64)(gZeroTimeCycles * ticksPerPeriod);
    *seed = 1;
    pthread_mutex_unlock(&gMutex);
    return noErr;
}

static OSStatus WillDoIOOperation(AudioServerPlugInDriverRef d, AudioObjectID id, UInt32 client, UInt32 op, Boolean* willDo, Boolean* inPlace) {
    (void)d; (void)id; (void)client;
    // WriteMix delivers the final mix of every client, once per cycle.
    *willDo = (op == kAudioServerPlugInIOOperationWriteMix);
    *inPlace = true;
    return noErr;
}

static OSStatus BeginIOOperation(AudioServerPlugInDriverRef d, AudioObjectID id, UInt32 client, UInt32 op, UInt32 frames, const AudioServerPlugInIOCycleInfo* ci) {
    (void)d; (void)id; (void)client; (void)op; (void)frames; (void)ci;
    return noErr;
}

static OSStatus DoIOOperation(AudioServerPlugInDriverRef d, AudioObjectID id, AudioObjectID stream, UInt32 client, UInt32 op, UInt32 frames, const AudioServerPlugInIOCycleInfo* ci, void* main, void* secondary) {
    (void)d; (void)id; (void)stream; (void)client; (void)secondary;
    if (op != kAudioServerPlugInIOOperationWriteMix || gSocket < 0 || main == NULL || frames == 0) return noErr;
    if (frames > kMaxFramesPerPacket) frames = kMaxFramesPerPacket;

    // The HAL presents these frames at mOutputTime + the device latency;
    // Crossfeed's scheduler supplies that latency, so the capture
    // timestamp is mOutputTime itself, mapped to host nanoseconds.
    pthread_mutex_lock(&gMutex);
    UInt64 hostTicks = gAnchorHostTime + (UInt64)(ci->mOutputTime.mSampleTime * gHostTicksPerFrame);
    pthread_mutex_unlock(&gMutex);
    UInt64 hostNs = hostTicks * gTimebase.numer / gTimebase.denom;

    // One datagram: magic(4) | host_ns(8) | frame_count(4) | float32 L/R…
    UInt8 hdr[16];
    UInt32 magic = kPacketMagic;
    memcpy(hdr, &magic, 4);
    memcpy(hdr + 4, &hostNs, 8);
    memcpy(hdr + 12, &frames, 4);
    struct iovec iov[2];
    iov[0].iov_base = hdr;
    iov[0].iov_len = sizeof(hdr);
    iov[1].iov_base = main;
    iov[1].iov_len = (size_t)frames * kChannels * sizeof(float);
    struct msghdr msg;
    memset(&msg, 0, sizeof(msg));
    msg.msg_iov = iov;
    msg.msg_iovlen = 2;
    sendmsg(gSocket, &msg, MSG_DONTWAIT);
    return noErr;
}

static OSStatus EndIOOperation(AudioServerPlugInDriverRef d, AudioObjectID id, UInt32 client, UInt32 op, UInt32 frames, const AudioServerPlugInIOCycleInfo* ci) {
    (void)d; (void)id; (void)client; (void)op; (void)frames; (void)ci;
    return noErr;
}
