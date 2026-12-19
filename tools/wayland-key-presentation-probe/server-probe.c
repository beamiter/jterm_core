#define _GNU_SOURCE
#include <wayland-server.h>
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <sys/mman.h>
static FILE *out;
static unsigned serial;
struct pool {struct wl_client *client;unsigned id;void *data;size_t size;} pools[128];static int npool;
struct buffer {struct wl_client *client;unsigned id;struct pool *pool;int offset,w,h,stride;unsigned format;} buffers[256];static int nbuffer;
struct pending {struct wl_resource *surface,*buffer;unsigned feedback;} states[128];
static long long now(void){struct timespec t;clock_gettime(CLOCK_MONOTONIC,&t);return (long long)t.tv_sec*1000000000+t.tv_nsec;}
static struct pending *state(struct wl_resource *s){for(int i=0;i<128;i++)if(states[i].surface==s||!states[i].surface){states[i].surface=s;return &states[i];}abort();}
static void logmsg(void *u,enum wl_protocol_logger_type dir,const struct wl_protocol_logger_message *m){
 const char *cl=wl_resource_get_class(m->resource),*name=m->message->name;unsigned id=wl_resource_get_id(m->resource);pid_t pid;wl_client_get_credentials(wl_resource_get_client(m->resource),&pid,NULL,NULL);
 struct wl_client *client=wl_resource_get_client(m->resource);
 if(dir==WL_PROTOCOL_LOGGER_REQUEST&&!strcmp(cl,"wl_shm")&&!strcmp(name,"create_pool")){if(npool==128)abort();struct pool *p=&pools[npool++];p->client=client;p->id=m->arguments[0].n;p->size=m->arguments[2].i;p->data=mmap(NULL,p->size,PROT_READ,MAP_SHARED,m->arguments[1].h,0);if(p->data==MAP_FAILED)abort();}
 if(dir==WL_PROTOCOL_LOGGER_REQUEST&&!strcmp(cl,"wl_shm_pool")&&!strcmp(name,"create_buffer")){struct pool *p=NULL;for(int i=npool-1;i>=0;i--)if(pools[i].client==client&&pools[i].id==id){p=&pools[i];break;}if(!p||nbuffer==256)abort();buffers[nbuffer++]=(struct buffer){client,m->arguments[0].n,p,m->arguments[1].i,m->arguments[2].i,m->arguments[3].i,m->arguments[4].i,m->arguments[5].u};}
 if(strcmp(cl,"wl_surface")&&strcmp(cl,"wp_presentation")&&strcmp(cl,"wp_presentation_feedback")&&strcmp(cl,"wl_shm")&&strcmp(cl,"wl_shm_pool"))return;
 fprintf(out,"{\"ns\":%lld,\"pid\":%d,\"direction\":%d,\"class\":\"%s\",\"id\":%u,\"name\":\"%s\"",now(),pid,dir,cl,id,name);
 if(dir==WL_PROTOCOL_LOGGER_REQUEST&&!strcmp(cl,"wl_surface")){
  struct pending *s=state(m->resource);
  if(!strcmp(name,"attach")){s->buffer=(struct wl_resource*)m->arguments[0].o;fprintf(out,",\"buffer\":%u",s->buffer?wl_resource_get_id(s->buffer):0);}
  if(!strcmp(name,"commit")){
   fprintf(out,",\"commit\":%u,\"feedback\":%u,\"buffer\":%u",++serial,s->feedback,s->buffer?wl_resource_get_id(s->buffer):0);
   struct buffer *b=NULL;if(s->buffer)for(int i=nbuffer-1;i>=0;i--)if(buffers[i].client==client&&buffers[i].id==wl_resource_get_id(s->buffer)){b=&buffers[i];break;}
   if(b){int w=b->w,h=b->h,stride=b->stride;unsigned marker=0;int sane=w>=208&&w<=8192&&h>=32&&h<=8192&&stride>=w*4&&b->offset>=0&&(size_t)b->offset<=b->pool->size&&(size_t)stride<=((b->pool->size-(size_t)b->offset)/(size_t)h)&&(b->format==0||b->format==1);int valid=0;unsigned char *data=sane?(unsigned char*)b->pool->data+b->offset:NULL;
    int anchor_x=-1,anchor_y=-1,unit=0;
    for(int y=0;sane&&y<h&&!valid;y++)for(int x=0;x<w&&!valid;x++){
     unsigned char *p=data+y*stride+x*4;if(p[0]!=255||p[1]!=0||p[2]!=255)continue;
     int right=x;while(right<w){unsigned char*q=data+y*stride+right*4;if(q[0]!=255||q[1]!=0||q[2]!=255)break;right++;}int u=right-x;
     if(u<4||x+26*u>=w){x=right;continue;}unsigned value=0;int okay=1;
     for(int bit=0;bit<24;bit++){unsigned char*q=data+y*stride+(right+bit*u+u/2)*4;if(q[0]==250&&q[1]==250&&q[2]==250)value|=1u<<bit;else if(q[0]!=0||q[1]!=0||q[2]!=0)okay=0;}
     unsigned char*q=data+y*stride+(right+24*u+u/2)*4;if(q[0]!=255||q[1]!=0||q[2]!=255)okay=0;
     if(okay){valid=1;marker=value;anchor_x=x;anchor_y=y;unit=u;}else x=right;
    }
    if(valid){fprintf(out,",\"anchor_xy\":[%d,%d],\"bar_width\":%d,\"sample_bgr\":[",anchor_x,anchor_y,unit);for(int bit=0;bit<24;bit++){unsigned char*p=data+anchor_y*stride+(anchor_x+unit+bit*unit+unit/2)*4;fprintf(out,"%s[%u,%u,%u]",bit?",":"",p[0],p[1],p[2]);}fprintf(out,"]");}
    fprintf(out,",\"shm_width\":%d,\"shm_height\":%d,\"shm_stride\":%d,\"shm_format\":%u,\"marker_valid\":%s,\"marker\":%u",w,h,stride,b->format,valid?"true":"false",marker);
   }s->feedback=0;s->buffer=NULL;
  }
 }
 if(dir==WL_PROTOCOL_LOGGER_REQUEST&&!strcmp(cl,"wp_presentation")&&!strcmp(name,"feedback")){struct wl_resource *surface=(struct wl_resource*)m->arguments[0].o;unsigned fid=m->arguments[1].n;state(surface)->feedback=fid;fprintf(out,",\"surface\":%u,\"feedback\":%u",wl_resource_get_id(surface),fid);}
 if(dir==WL_PROTOCOL_LOGGER_EVENT&&!strcmp(name,"sync_output"))fprintf(out,",\"output_id\":%u",wl_resource_get_id((struct wl_resource*)m->arguments[0].o));
 if(dir==WL_PROTOCOL_LOGGER_EVENT){fprintf(out,",\"args\":[");for(int i=0;i<m->arguments_count;i++)fprintf(out,"%s%u",i?",":"",m->arguments[i].u);fprintf(out,"]");}
 fprintf(out,"}\n");fflush(out);
}
struct wl_display *wl_display_create(void){struct wl_display *(*real)(void)=dlsym(RTLD_NEXT,"wl_display_create");struct wl_display *d=real();out=fopen(getenv("JTERM_COMMIT_LOG"),"w");if(!out)abort();wl_display_add_protocol_logger(d,logmsg,NULL);return d;}
