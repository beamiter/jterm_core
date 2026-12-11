/* Public libghostty-vt text/column projection for captured application output. */
#define _POSIX_C_SOURCE 200809L
#include <ghostty/vt.h>
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

enum { ROWS=40, COLS=120, CHUNK=4096 };
static void require(int condition, const char *message) {
    if (!condition) { fprintf(stderr, "%s\n", message); exit(1); }
}
static uint64_t now_ns(void) {
    struct timespec value;
    require(clock_gettime(CLOCK_MONOTONIC,&value)==0,"clock unavailable");
    return (uint64_t)value.tv_sec*1000000000+value.tv_nsec;
}
static size_t utf8(uint32_t scalar, unsigned char *out) {
    require(scalar<=0x10ffff && !(scalar>=0xd800 && scalar<=0xdfff),"invalid Unicode scalar");
    if (scalar<0x80) {out[0]=scalar;return 1;}
    if (scalar<0x800) {out[0]=0xc0|(scalar>>6);out[1]=0x80|(scalar&63);return 2;}
    if (scalar<0x10000) {out[0]=0xe0|(scalar>>12);out[1]=0x80|((scalar>>6)&63);out[2]=0x80|(scalar&63);return 3;}
    out[0]=0xf0|(scalar>>18);out[1]=0x80|((scalar>>12)&63);out[2]=0x80|((scalar>>6)&63);out[3]=0x80|(scalar&63);return 4;
}
static void hex(const unsigned char *bytes, size_t count) {
    for (size_t i=0;i<count;i++) printf("%02x",bytes[i]);
}
static void row(GhosttyTerminal terminal, GhosttyPointTag tag, uint32_t y, size_t output_row) {
    unsigned char text[65536], heads[COLS][256];
    size_t used=0, lengths[COLS]={0};
    for(uint16_t x=0;x<COLS;x++) {
        GhosttyPoint point={.tag=tag,.value={.coordinate={.x=x,.y=y}}};
        GhosttyGridRef ref={0};GhosttyCell cell;GhosttyCellWide wide;
        require(ghostty_terminal_grid_ref(terminal,point,&ref)==GHOSTTY_SUCCESS &&
                ghostty_grid_ref_cell(&ref,&cell)==GHOSTTY_SUCCESS &&
                ghostty_cell_get(cell,GHOSTTY_CELL_DATA_WIDE,&wide)==GHOSTTY_SUCCESS,"cell unavailable");
        if(wide==GHOSTTY_CELL_WIDE_SPACER_TAIL) continue;
        uint32_t scalars[64];size_t count=0;
        require(ghostty_grid_ref_graphemes(&ref,scalars,64,&count)==GHOSTTY_SUCCESS,"cluster exceeds probe capacity");
        if(!count) {text[used++]=' ';continue;}
        for(size_t i=0;i<count;i++) lengths[x]+=utf8(scalars[i],heads[x]+lengths[x]);
        require(used+lengths[x]<=sizeof(text),"row exceeds probe capacity");
        memcpy(text+used,heads[x],lengths[x]);used+=lengths[x];
    }
    while(used && text[used-1]==' ')used--;
    printf("R %zu ",output_row);hex(text,used);putchar('\n');
    for(size_t x=0;x<COLS;x++)if(lengths[x] && !(lengths[x]==1 && heads[x][0]==' ')) {
        printf("H %zu %zu ",output_row,x);hex(heads[x],lengths[x]);putchar('\n');
    }
}
int main(int argc,char **argv) {
    require(argc==4 || (argc==5 && (!strcmp(argv[4],"--grapheme-mode=on") ||
                                  !strcmp(argv[4],"--grapheme-mode=off"))),
            "usage: ghostty-unicode-peer PAYLOAD REPEATS HISTORY_LIMIT [--grapheme-mode=on|off]");
    char *end;unsigned long repeats=strtoul(argv[2],&end,10);
    require(repeats && !*end,"invalid repeats");
    unsigned long limit=strtoul(argv[3],&end,10);require(limit<=1024 && !*end,"invalid history limit");
    FILE *file=fopen(argv[1],"rb");require(file && !fseek(file,0,SEEK_END),"payload unavailable");
    long length=ftell(file);require(length>0 && !fseek(file,0,SEEK_SET),"empty payload");
    unsigned char *payload=malloc((size_t)length);require(payload && fread(payload,1,(size_t)length,file)==(size_t)length,"payload read failed");fclose(file);
    GhosttyTerminal terminal;size_t bytes=limit?SIZE_MAX:0,lines=limit;
    require(ghostty_terminal_new(NULL,&terminal,COLS,ROWS)==GHOSTTY_SUCCESS &&
            ghostty_terminal_set(terminal,GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES,&bytes)==GHOSTTY_SUCCESS &&
            ghostty_terminal_set(terminal,GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_LINES,&lines)==GHOSTTY_SUCCESS,"terminal setup failed");
    if(argc==5) {
        GhosttyTerminalModeConfig mode={.mode=GHOSTTY_MODE_GRAPHEME_CLUSTER,
                                       .value=!strcmp(argv[4],"--grapheme-mode=on")};
        require(ghostty_terminal_set(terminal,GHOSTTY_TERMINAL_OPT_MODE_DEFAULT,&mode)==GHOSTTY_SUCCESS &&
                ghostty_terminal_set(terminal,GHOSTTY_TERMINAL_OPT_MODE,&mode)==GHOSTTY_SUCCESS,
                "grapheme mode setup failed");
    }
    uint64_t start=now_ns();
    for(unsigned long repeat=0;repeat<repeats;repeat++)for(size_t offset=0;offset<(size_t)length;offset+=CHUNK) {
        size_t count=(size_t)length-offset;ghostty_terminal_vt_write(terminal,payload+offset,count<CHUNK?count:CHUNK);
    }
    uint64_t elapsed=now_ns()-start;
    size_t saved;uint16_t x,y;GhosttyTerminalScreen screen;
    GhosttyTerminalModeConfig mode={.mode=GHOSTTY_MODE_GRAPHEME_CLUSTER};
    require(ghostty_terminal_get(terminal,GHOSTTY_TERMINAL_DATA_SCROLLBACK_ROWS,&saved)==GHOSTTY_SUCCESS &&
            ghostty_terminal_get(terminal,GHOSTTY_TERMINAL_DATA_CURSOR_X,&x)==GHOSTTY_SUCCESS &&
            ghostty_terminal_get(terminal,GHOSTTY_TERMINAL_DATA_CURSOR_Y,&y)==GHOSTTY_SUCCESS &&
            ghostty_terminal_get(terminal,GHOSTTY_TERMINAL_DATA_ACTIVE_SCREEN,&screen)==GHOSTTY_SUCCESS &&
            ghostty_terminal_get(terminal,GHOSTTY_TERMINAL_DATA_MODE,&mode)==GHOSTTY_SUCCESS,"terminal state unavailable");
    printf("M %" PRIu64 " NA %u %u %zu 120 40\n",elapsed,y,x,saved);
    printf("G %u\n",mode.value);printf("S %u\n",screen);
    for(size_t i=0;i<saved;i++)row(terminal,GHOSTTY_POINT_TAG_HISTORY,(uint32_t)i,i);
    for(size_t i=0;i<ROWS;i++)row(terminal,GHOSTTY_POINT_TAG_ACTIVE,(uint32_t)i,saved+i);
    ghostty_terminal_free(terminal);free(payload);return 0;
}
