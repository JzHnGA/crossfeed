// Crossfeed virtual output device (macOS AudioServerPlugIn).
//
// Registers a "Crossfeed" output device in the macOS HAL. Any app that plays
// to it has its audio captured here. The captured frames are written into a
// ring buffer (see the `// TODO(wire-to-engine)` hook) that the next step
// feeds into Crossfeed's capture channel over a mach service / socket.
//
// Reference: Apple's SampleAudioPlugin + BlackHole. Install with install.sh.

#include <CoreAudio/CoreAudio.h>
#include <CoreAudio/AudioServerPlugIn.h>
#include <CoreFoundation/CoreFoundation.h>
#include <mach/mach_time.h>
#include <pthread.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <netinet/in.h>
#include <arpa/inet.h>
#include <unistd.h>
#include <errno.h>

// Localhost endpoint the Crossfeed "HAL source" listens on.
#define kCrossfeedPort 47801
#define kPacketMagic 0x4C484658  // "X F H L" little-endian
// Control datagram from the app back to the driver, on the same socket:
// magic(4) | latency_frames(4). The app resends it every second.
#define kControlMagic 0x43484658 // "X F H C" little-endian
// No control datagram for this long → Crossfeed stopped; report 0 again.
#define kControlStaleSeconds 5
// Ignore changes smaller than this (5 ms) so players are not told to
// re-sync for jitter. Crossfeed moves its delay in 10 ms steps.
#define kLatencyMinChangeFrames 240
// Sample frames between two zero timestamps (the HAL's clock ticks).
#define kZeroTimeStampPeriod 16384

#define kObjectID_Device 2
#define kObjectID_Stream 3

static AudioServerPlugInHostInterface* gHost = NULL;
static AudioServerPlugInDriverInterface gPlugInInterface;

static CFStringRef gDeviceName = NULL;     // "Crossfeed"
static CFStringRef gDeviceUID = NULL;      // "Crossfeed.DeviceUID"

static AudioStreamBasicDescription gFormat = {
    .mSampleRate = 48000.0,
    .mFormatID = kAudioFormatLinearPCM,
    .mFormatFlags = kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
    .mBytesPerPacket = 8,
    .mFramesPerPacket = 1,
    .mBytesPerFrame = 8,
    .mChannelsPerFrame = 2,
    .mBitsPerChannel = 32,
};

// Capture ring buffer (data is currently consumed nowhere).
#define kRingFrames (48000 * 4)
static float gRingL[kRingFrames];
static float gRingR[kRingFrames];
static volatile UInt64 gRingWrite = 0;

static UInt32 gBufferFrameSize = 512;
// Clock: anchored at StartIO, advanced one period at a time in
// GetZeroTimeStamp from the host clock (the same scheme as BlackHole).
static UInt64 gAnchorHostTime = 0;
static UInt64 gZeroTimeCycles = 0;
static Float64 gHostTicksPerFrame = 0.0;

// End-to-end delay Crossfeed adds between this device and the speakers,
// in frames. Reported as kAudioDevicePropertyLatency so players (AVFoundation,
// browsers, mpv/IINA…) hold their video back by the same amount — the
// AirPlay model. Written by the control thread, read by the HAL.
static volatile UInt32 gLatencyFrames = 0;
static UInt64 gLastControlHostTime = 0;

// UDP capture socket + timebase.
static int gSocket = -1;
static mach_timebase_info_data_t gTimebase;

static pthread_mutex_t gMutex = PTHREAD_MUTEX_INITIALIZER;
static UInt32 gRefCount = 1;

static CFStringRef MakeStr(const char* s) {
    return CFStringCreateWithCString(kCFAllocatorDefault, s, kCFStringEncodingUTF8);
}

// ===================================================================
#pragma mark - Properties

static Boolean HasProperty(AudioServerPlugInDriverRef driver, AudioObjectID id, pid_t client, const AudioObjectPropertyAddress* a) {
    switch (id) {
        case kAudioObjectPlugInObject:
            return a->mSelector == kAudioObjectPropertyName || a->mSelector == kAudioObjectPropertyManufacturer;
        case kObjectID_Device:
            return a->mSelector == kAudioObjectPropertyName
                || a->mSelector == kAudioObjectPropertyManufacturer
                || a->mSelector == kAudioObjectPropertyOwnedObjects
                || a->mSelector == kAudioDevicePropertyDeviceUID
                || a->mSelector == kAudioDevicePropertyModelUID
                || a->mSelector == kAudioDevicePropertyTransportType
                || a->mSelector == kAudioDevicePropertyDeviceIsAlive
                || a->mSelector == kAudioDevicePropertyStreams
                || a->mSelector == kAudioDevicePropertyStreamConfiguration
                || a->mSelector == kAudioDevicePropertyNominalSampleRate
                || a->mSelector == kAudioDevicePropertyAvailableNominalSampleRates
                || a->mSelector == kAudioDevicePropertyBufferFrameSize
                || a->mSelector == kAudioDevicePropertyLatency
                || a->mSelector == kAudioDevicePropertySafetyOffset
                || a->mSelector == kAudioDevicePropertyZeroTimeStampPeriod
                || a->mSelector == kAudioDevicePropertyClockDomain
                || a->mSelector == kAudioDevicePropertyDeviceCanBeDefaultDevice
                || a->mSelector == kAudioDevicePropertyIsHidden;
        case kObjectID_Stream:
            return a->mSelector == kAudioObjectPropertyName
                || a->mSelector == kAudioStreamPropertyDirection
                || a->mSelector == kAudioStreamPropertyIsActive
                || a->mSelector == kAudioStreamPropertyStartingChannel
                || a->mSelector == kAudioStreamPropertyLatency
                || a->mSelector == kAudioStreamPropertyVirtualFormat
                || a->mSelector == kAudioStreamPropertyAvailableVirtualFormats;
        default:
            return false;
    }
}

static OSStatus IsPropertySettable(AudioServerPlugInDriverRef driver, AudioObjectID id, pid_t client, const AudioObjectPropertyAddress* a, Boolean* out) {
    *out = (id == kObjectID_Device)
        && (a->mSelector == kAudioDevicePropertyNominalSampleRate || a->mSelector == kAudioDevicePropertyBufferFrameSize);
    return noErr;
}

static OSStatus GetPropertyDataSize(AudioServerPlugInDriverRef driver, AudioObjectID id, pid_t client,
                                    const AudioObjectPropertyAddress* a, UInt32 qsize, const void* qdata, UInt32* outSize) {
    (void)qsize; (void)qdata;
    switch (a->mSelector) {
        case kAudioObjectPropertyName:
        case kAudioObjectPropertyManufacturer:
        case kAudioDevicePropertyDeviceUID:
        case kAudioDevicePropertyModelUID:
            *outSize = sizeof(CFStringRef); return noErr;
        case kAudioObjectPropertyOwnedObjects:
        case kAudioDevicePropertyStreams:
            *outSize = sizeof(AudioObjectID); return noErr;
        case kAudioDevicePropertyTransportType:
        case kAudioDevicePropertyDeviceIsAlive:
        case kAudioDevicePropertyIsHidden:
        case kAudioDevicePropertyDeviceCanBeDefaultDevice:
        case kAudioDevicePropertyClockDomain:
        case kAudioDevicePropertyBufferFrameSize:
        case kAudioStreamPropertyIsActive:
        case kAudioStreamPropertyDirection:
        case kAudioStreamPropertyStartingChannel:
        case kAudioDevicePropertyLatency: // == kAudioStreamPropertyLatency ('ltnc')
        case kAudioDevicePropertySafetyOffset:
        case kAudioDevicePropertyZeroTimeStampPeriod:
            *outSize = sizeof(UInt32); return noErr;
        case kAudioDevicePropertyStreamConfiguration:
            *outSize = (UInt32)(offsetof(AudioBufferList, mBuffers) + sizeof(AudioBuffer)); return noErr;
        case kAudioDevicePropertyNominalSampleRate:
            *outSize = sizeof(Float64); return noErr;
        case kAudioDevicePropertyAvailableNominalSampleRates:
            *outSize = sizeof(AudioValueRange); return noErr;
        case kAudioStreamPropertyVirtualFormat:
        case kAudioStreamPropertyAvailableVirtualFormats:
            *outSize = sizeof(AudioStreamBasicDescription); return noErr;
        default:
            return kAudioHardwareUnknownPropertyError;
    }
}

static OSStatus GetPropertyData(AudioServerPlugInDriverRef driver, AudioObjectID id, pid_t client,
                                const AudioObjectPropertyAddress* a, UInt32 qsize, const void* qdata,
                                UInt32 inSize, UInt32* outSize, void* out) {
    (void)qsize; (void)qdata;
    UInt32 one = 1, zero = 0;
    Float64 rate = gFormat.mSampleRate;
    AudioValueRange range = { 48000.0, 48000.0 };

    switch (a->mSelector) {
        case kAudioObjectPropertyName:
            if (inSize < sizeof(CFStringRef)) return kAudioHardwareBadPropertySizeError;
            *(CFStringRef*)out = (id == kObjectID_Stream) ? MakeStr("Crossfeed output stream") : gDeviceName;
            *outSize = sizeof(CFStringRef); return noErr;
        case kAudioObjectPropertyManufacturer:
            if (inSize < sizeof(CFStringRef)) return kAudioHardwareBadPropertySizeError;
            *(CFStringRef*)out = gDeviceName;
            *outSize = sizeof(CFStringRef); return noErr;
        case kAudioDevicePropertyDeviceUID:
        case kAudioDevicePropertyModelUID:
            if (inSize < sizeof(CFStringRef)) return kAudioHardwareBadPropertySizeError;
            *(CFStringRef*)out = gDeviceUID;
            *outSize = sizeof(CFStringRef); return noErr;
        case kAudioObjectPropertyOwnedObjects:
        case kAudioDevicePropertyStreams:
            if (inSize < sizeof(AudioObjectID)) return kAudioHardwareBadPropertySizeError;
            *(AudioObjectID*)out = kObjectID_Stream;
            *outSize = sizeof(AudioObjectID); return noErr;
        case kAudioDevicePropertyTransportType:
            *(UInt32*)out = kAudioDeviceTransportTypeVirtual; *outSize = sizeof(UInt32); return noErr;
        case kAudioDevicePropertyDeviceIsAlive:
        case kAudioDevicePropertyDeviceCanBeDefaultDevice:
        case kAudioStreamPropertyIsActive:
            *(UInt32*)out = one; *outSize = sizeof(UInt32); return noErr;
        case kAudioDevicePropertyIsHidden:
            *(UInt32*)out = zero; *outSize = sizeof(UInt32); return noErr;
        case kAudioDevicePropertyStreamConfiguration: {
            AudioBufferList* l = out;
            l->mNumberBuffers = 1;
            l->mBuffers[0].mNumberChannels = 2;
            l->mBuffers[0].mDataByteSize = 0;
            l->mBuffers[0].mData = NULL;
            *outSize = (UInt32)(offsetof(AudioBufferList, mBuffers) + sizeof(AudioBuffer)); return noErr;
        }
        case kAudioDevicePropertyNominalSampleRate:
            *(Float64*)out = rate; *outSize = sizeof(Float64); return noErr;
        case kAudioDevicePropertyAvailableNominalSampleRates:
            *(AudioValueRange*)out = range; *outSize = sizeof(AudioValueRange); return noErr;
        case kAudioDevicePropertyBufferFrameSize:
            *(UInt32*)out = gBufferFrameSize; *outSize = sizeof(UInt32); return noErr;
        case kAudioDevicePropertyLatency:
            // kAudioStreamPropertyLatency is the same selector ('ltnc'), so
            // tell them apart by object. The stream adds no latency of its
            // own. Only the device's output side carries Crossfeed's delay;
            // the device has no input scope.
            *(UInt32*)out = (id == kObjectID_Stream || a->mScope == kAudioObjectPropertyScopeInput) ? 0 : gLatencyFrames;
            *outSize = sizeof(UInt32); return noErr;
        case kAudioDevicePropertySafetyOffset:
            *(UInt32*)out = zero; *outSize = sizeof(UInt32); return noErr;
        case kAudioDevicePropertyZeroTimeStampPeriod:
            *(UInt32*)out = kZeroTimeStampPeriod; *outSize = sizeof(UInt32); return noErr;
        case kAudioDevicePropertyClockDomain:
            *(UInt32*)out = zero; *outSize = sizeof(UInt32); return noErr;
        case kAudioStreamPropertyDirection:
            *(UInt32*)out = zero; *outSize = sizeof(UInt32); return noErr; // 0 = output
        case kAudioStreamPropertyStartingChannel:
            *(UInt32*)out = one; *outSize = sizeof(UInt32); return noErr;
        case kAudioStreamPropertyVirtualFormat:
        case kAudioStreamPropertyAvailableVirtualFormats:
            if (inSize < sizeof(AudioStreamBasicDescription)) return kAudioHardwareBadPropertySizeError;
            *(AudioStreamBasicDescription*)out = gFormat;
            *outSize = sizeof(AudioStreamBasicDescription); return noErr;
        default:
            return kAudioHardwareUnknownPropertyError;
    }
}

static OSStatus SetPropertyData(AudioServerPlugInDriverRef driver, AudioObjectID id, pid_t client,
                                const AudioObjectPropertyAddress* a, UInt32 qsize, const void* qdata,
                                UInt32 inSize, const void* in) {
    (void)qsize; (void)qdata;
    switch (a->mSelector) {
        case kAudioDevicePropertyNominalSampleRate:
            if (inSize != sizeof(Float64)) return kAudioHardwareBadPropertySizeError;
            gFormat.mSampleRate = *(const Float64*)in; return noErr;
        case kAudioDevicePropertyBufferFrameSize:
            if (inSize != sizeof(UInt32)) return kAudioHardwareBadPropertySizeError;
            gBufferFrameSize = *(const UInt32*)in; return noErr;
        default:
            return kAudioHardwareUnknownPropertyError;
    }
}

// ===================================================================
#pragma mark - Driver interface

static ULONG AddRef(void* driver);
static ULONG Release(void* driver);

static HRESULT QueryInterface(void* driver, REFIID uuid, LPVOID* outInterface) {
    CFUUIDBytes wanted = CFUUIDGetUUIDBytes(kAudioServerPlugInDriverInterfaceUUID);
    if (memcmp(&uuid, &wanted, sizeof(CFUUIDBytes)) == 0) {
        *outInterface = &gPlugInInterface;
        AddRef(driver);
        return 0; // S_OK
    }
    *outInterface = NULL;
    return 0x80004002; // E_NOINTERFACE
}

static ULONG AddRef(void* driver) { return ++gRefCount; }
static ULONG Release(void* driver) { return --gRefCount; }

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

static OSStatus Initialize(AudioServerPlugInDriverRef driver, AudioServerPlugInHostRef host) {
    gHost = (AudioServerPlugInHostInterface*)host;
    gDeviceName = MakeStr("Crossfeed");
    gDeviceUID = MakeStr("Crossfeed.DeviceUID");
    mach_timebase_info(&gTimebase);

    // Stream captured audio to the localhost HAL source. The send buffer is
    // sized generously; a realtime send() to a connected loopback socket is
    // non-blocking in practice, and a dropped packet is recovered downstream.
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
        // recv() in the control thread wakes at least once a second so a
        // stale latency is cleared even when the app has gone away.
        struct timeval tv = { .tv_sec = 1, .tv_usec = 0 };
        setsockopt(gSocket, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));
        pthread_t th;
        if (pthread_create(&th, NULL, ControlThread, NULL) == 0) pthread_detach(th);
    }
    return noErr;
}

static OSStatus CreateDevice(AudioServerPlugInDriverRef driver, CFDictionaryRef description,
                             const AudioServerPlugInClientInfo* clientInfo, AudioObjectID* outDeviceID) {
    *outDeviceID = kObjectID_Device;
    return noErr;
}

static OSStatus DestroyDevice(AudioServerPlugInDriverRef driver, AudioObjectID id) { return noErr; }
static OSStatus AddDeviceClient(AudioServerPlugInDriverRef driver, AudioObjectID id, const AudioServerPlugInClientInfo* clientInfo) { return noErr; }
static OSStatus RemoveDeviceClient(AudioServerPlugInDriverRef driver, AudioObjectID id, const AudioServerPlugInClientInfo* clientInfo) { return noErr; }
static OSStatus PerformDeviceConfigurationChange(AudioServerPlugInDriverRef driver, AudioObjectID id, UInt64 action, void* info) { return noErr; }
static OSStatus AbortDeviceConfigurationChange(AudioServerPlugInDriverRef driver, AudioObjectID id, UInt64 action, void* info) { return noErr; }

static OSStatus StartIO(AudioServerPlugInDriverRef driver, AudioObjectID id, UInt32 clientID) {
    pthread_mutex_lock(&gMutex);
    gHostTicksPerFrame = (1e9 / gFormat.mSampleRate) * (Float64)gTimebase.denom / (Float64)gTimebase.numer;
    gAnchorHostTime = mach_absolute_time();
    gZeroTimeCycles = 0;
    pthread_mutex_unlock(&gMutex);
    return noErr;
}

static OSStatus StopIO(AudioServerPlugInDriverRef driver, AudioObjectID id, UInt32 clientID) { return noErr; }

static OSStatus GetZeroTimeStamp(AudioServerPlugInDriverRef driver, AudioObjectID id, UInt32 clientID,
                             Float64* sampleTime, UInt64* hostTime, UInt64* seed) {
    // Advance the clock one period at a time as host time passes it; the
    // HAL interpolates in between. A timestamp that never moves (the old
    // stub) leaves the HAL without a running clock.
    pthread_mutex_lock(&gMutex);
    Float64 ticksPerPeriod = gHostTicksPerFrame * kZeroTimeStampPeriod;
    UInt64 now = mach_absolute_time();
    while (gAnchorHostTime + (UInt64)((gZeroTimeCycles + 1) * ticksPerPeriod) <= now) {
        gZeroTimeCycles++;
    }
    *sampleTime = (Float64)(gZeroTimeCycles * kZeroTimeStampPeriod);
    *hostTime = gAnchorHostTime + (UInt64)(gZeroTimeCycles * ticksPerPeriod);
    *seed = 1;
    pthread_mutex_unlock(&gMutex);
    return noErr;
}

static OSStatus WillDoIOOperation(AudioServerPlugInDriverRef driver, AudioObjectID id, UInt32 clientID,
                              UInt32 operationID, Boolean* willDo, Boolean* willDoInPlace) {
    *willDo = (operationID == kAudioServerPlugInIOOperationProcessOutput
               || operationID == kAudioServerPlugInIOOperationMixOutput);
    *willDoInPlace = false;
    return noErr;
}

static OSStatus BeginIOOperation(AudioServerPlugInDriverRef driver, AudioObjectID id, UInt32 clientID,
                                 UInt32 operationID, UInt32 frameSize, const AudioServerPlugInIOCycleInfo* cycleInfo) {
    return noErr;
}

static OSStatus DoIOOperation(AudioServerPlugInDriverRef driver, AudioObjectID id, AudioObjectID streamID,
                              UInt32 clientID, UInt32 operationID, UInt32 frameSize,
                              const AudioServerPlugInIOCycleInfo* cycleInfo, void* mainBuffer, void* secondaryBuffer) {
    if ((operationID == kAudioServerPlugInIOOperationProcessOutput || operationID == kAudioServerPlugInIOOperationMixOutput)
        && gSocket >= 0 && mainBuffer != NULL) {
        const float* src = (const float*)mainBuffer; // interleaved L/R float32
        UInt64 write = gRingWrite;
        for (UInt32 f = 0; f < frameSize; f++) {
            UInt64 idx = (write + f) % kRingFrames;
            gRingL[idx] = src[2 * f];
            gRingR[idx] = src[2 * f + 1];
        }
        gRingWrite = write + frameSize;

        // Map the output sample time to host ticks for a sample-accurate
        // capture timestamp, then convert to nanoseconds.
        // The HAL presents these frames at mOutputTime + kAudioDevicePropertyLatency;
        // Crossfeed's own scheduler supplies that latency, so the capture
        // timestamp is mOutputTime itself.
        pthread_mutex_lock(&gMutex);
        UInt64 hostTicks = gAnchorHostTime + (UInt64)(cycleInfo->mOutputTime.mSampleTime * cycleInfo->mDeviceHostTicksPerFrame);
        pthread_mutex_unlock(&gMutex);
        UInt64 hostNs = hostTicks * gTimebase.numer / gTimebase.denom;

        // Packet (one datagram): magic(4) | host_ns(8) | frame_count(4) | samples…
        UInt8 hdr[16];
        UInt32 magic = kPacketMagic;
        UInt32 frames = frameSize;
        UInt32 nbytes = frames * 2 * 4;
        memcpy(hdr, &magic, 4);
        memcpy(hdr + 4, &hostNs, 8);
        memcpy(hdr + 12, &frames, 4);
        struct iovec iov[2];
        iov[0].iov_base = hdr;
        iov[0].iov_len = sizeof(hdr);
        iov[1].iov_base = mainBuffer;
        iov[1].iov_len = nbytes;
        struct msghdr msg;
        memset(&msg, 0, sizeof(msg));
        msg.msg_iov = iov;
        msg.msg_iovlen = 2;
        sendmsg(gSocket, &msg, 0);
    }
    return noErr;
}

static OSStatus EndIOOperation(AudioServerPlugInDriverRef driver, AudioObjectID id, UInt32 clientID,
                               UInt32 operationID, UInt32 frameSize, const AudioServerPlugInIOCycleInfo* cycleInfo) {
    return noErr;
}

// ===================================================================
#pragma mark - The vtable

static AudioServerPlugInDriverInterface gPlugInInterface = {
    NULL,                                       // _reserved
    QueryInterface, AddRef, Release,
    Initialize,
    CreateDevice, DestroyDevice,
    AddDeviceClient, RemoveDeviceClient,
    PerformDeviceConfigurationChange, AbortDeviceConfigurationChange,
    HasProperty, IsPropertySettable, GetPropertyDataSize, GetPropertyData, SetPropertyData,
    StartIO, StopIO,
    GetZeroTimeStamp, WillDoIOOperation, BeginIOOperation, DoIOOperation, EndIOOperation,
};

// ===================================================================
#pragma mark - Factory

void* AudioServerPlugInMain(CFAllocatorRef allocator, CFUUIDRef requestedTypeUUID) {
    if (CFEqual(requestedTypeUUID, kAudioServerPlugInTypeUUID)) {
        return &gPlugInInterface;
    }
    return NULL;
}
