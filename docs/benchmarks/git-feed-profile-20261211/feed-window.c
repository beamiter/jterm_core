#define _GNU_SOURCE
#include <dlfcn.h>
#include <link.h>
#include <stdint.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

static int (*real_clock)(clockid_t, struct timespec *);
static int (*start_profile)(const char *);
static void (*stop_profile)(void);
static uintptr_t starts[8], ends[8], image;
static size_t segments;
static _Atomic unsigned calls;
static _Thread_local int nested;
static int started, stopped;
static uintptr_t first_pc, second_pc;

static int collect(struct dl_phdr_info *info, size_t bytes, void *unused) {
    (void)bytes; (void)unused;
    if (info->dlpi_name && *info->dlpi_name) return 0;
    image = info->dlpi_addr;
    for (unsigned i=0;i<info->dlpi_phnum;i++) {
        const ElfW(Phdr) *header=&info->dlpi_phdr[i];
        if (header->p_type==PT_LOAD && (header->p_flags&PF_X)) {
            if (segments==8) _exit(125);
            starts[segments]=image+header->p_vaddr;
            ends[segments]=starts[segments]+header->p_memsz;
            segments++;
        }
    }
    return 1;
}
__attribute__((constructor)) static void initialize(void) {
    real_clock=dlsym(RTLD_NEXT,"clock_gettime");
    start_profile=dlsym(RTLD_DEFAULT,"ProfilerStart");
    stop_profile=dlsym(RTLD_DEFAULT,"ProfilerStop");
    dl_iterate_phdr(collect,NULL);
    if (!real_clock || !start_profile || !stop_profile || !segments) _exit(124);
}
int clock_gettime(clockid_t id, struct timespec *value) {
    if (!real_clock) return (int)syscall(SYS_clock_gettime,id,value);
    int result=real_clock(id,value);
    if (nested || id!=CLOCK_PROCESS_CPUTIME_ID) return result;
    uintptr_t pc=(uintptr_t)__builtin_return_address(0);
    int main=0;
    for(size_t i=0;i<segments;i++)if(pc>=starts[i] && pc<ends[i])main=1;
    if (!main) return result;
    nested=1;
    unsigned call=atomic_fetch_add(&calls,1)+1;
    if(call==1) {
        const char *path=getenv("JTERM_CPU_PROFILE");
        if(!path || !start_profile(path)) _exit(123);
        first_pc=pc-image;started=1;
    } else if(call==2) {
        second_pc=pc-image;stop_profile();stopped=1;
    }
    nested=0;
    return result;
}
__attribute__((destructor)) static void receipt(void) {
    const char *path=getenv("JTERM_CPU_PROFILE_RECEIPT");
    if(!path) return;
    FILE *file=fopen(path,"w");
    if(!file) _exit(122);
    fprintf(file,"{\"main_process_clock_reads\":%u,\"started\":%d,\"stopped\":%d,\"first_return_pc\":%llu,\"second_return_pc\":%llu}\n",
            atomic_load(&calls),started,stopped,(unsigned long long)first_pc,(unsigned long long)second_pc);
    fclose(file);
}
