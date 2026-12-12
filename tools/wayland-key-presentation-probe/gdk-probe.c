#define _GNU_SOURCE
#include <gtk/gtk.h>
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
gint64 gdk_frame_timings_get_presentation_time(GdkFrameTimings*t){gint64(*real)(GdkFrameTimings*)=dlsym(RTLD_NEXT,"gdk_frame_timings_get_presentation_time");gint64 value=real(t);static FILE*out;if(!out)out=fopen(getenv("JTERM_GDK_PROBE_LOG"),"w");if(!out)abort();struct timespec now;clock_gettime(CLOCK_MONOTONIC,&now);fprintf(out,"{\"ns\":%lld,\"frame_counter\":%lld,\"frame_time_us\":%lld,\"presentation_time_us\":%lld,\"complete\":%s}\n",(long long)now.tv_sec*1000000000+now.tv_nsec,(long long)gdk_frame_timings_get_frame_counter(t),(long long)gdk_frame_timings_get_frame_time(t),(long long)value,gdk_frame_timings_get_complete(t)?"true":"false");fflush(out);return value;}
