/*
 * minimal.c - the smallest GLES2 client that makes the driver compile a
 * fragment shader: a pbuffer EGL surface, a trivial solid-colour shader and
 * one triangle draw.  Run it under libshaderdump.so to capture the compiled
 * Valhall shaders.
 */
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES2/gl2.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
#include <wayland-client.h>

static const char *vs_src =
   "attribute vec2 pos;\n"
   "void main() { gl_Position = vec4(pos, 0.0, 1.0); }\n";

static const char *fs_src =
   "precision mediump float;\n"
   "void main() { gl_FragColor = vec4(1.0, 0.0, 0.0, 1.0); }\n";

static GLuint
compile(GLenum type, const char *src)
{
   GLuint s = glCreateShader(type);
   glShaderSource(s, 1, &src, NULL);
   glCompileShader(s);
   GLint ok = 0;
   glGetShaderiv(s, GL_COMPILE_STATUS, &ok);
   if (!ok) {
      char log[1024];
      glGetShaderInfoLog(s, sizeof(log), NULL, log);
      fprintf(stderr, "shader compile failed: %s\n", log);
      exit(1);
   }
   return s;
}

int
main(void)
{
   struct wl_display *wl = wl_display_connect(NULL);
   if (!wl) {
      fprintf(stderr, "no wayland display\n");
      return 1;
   }

   EGLDisplay dpy = eglGetDisplay((EGLNativeDisplayType)wl);
   if (dpy == EGL_NO_DISPLAY || !eglInitialize(dpy, NULL, NULL)) {
      fprintf(stderr, "eglInitialize failed: 0x%x\n", eglGetError());
      return 1;
   }
   eglBindAPI(EGL_OPENGL_ES_API);

   EGLint cfg_attrs[] = {
      EGL_SURFACE_TYPE, EGL_PBUFFER_BIT,
      EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT,
      EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8,
      EGL_NONE,
   };
   EGLConfig cfg;
   EGLint n = 0;
   if (!eglChooseConfig(dpy, cfg_attrs, &cfg, 1, &n) || n < 1) {
      fprintf(stderr, "eglChooseConfig failed\n");
      return 1;
   }

   EGLint pb_attrs[] = { EGL_WIDTH, 256, EGL_HEIGHT, 256, EGL_NONE };
   EGLSurface surf = eglCreatePbufferSurface(dpy, cfg, pb_attrs);
   if (surf == EGL_NO_SURFACE) {
      fprintf(stderr, "eglCreatePbufferSurface failed: 0x%x\n", eglGetError());
      return 1;
   }

   EGLint ctx_attrs[] = { EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE };
   EGLContext ctx = eglCreateContext(dpy, cfg, EGL_NO_CONTEXT, ctx_attrs);
   if (ctx == EGL_NO_CONTEXT) {
      fprintf(stderr, "eglCreateContext failed: 0x%x\n", eglGetError());
      return 1;
   }
   if (!eglMakeCurrent(dpy, surf, surf, ctx)) {
      fprintf(stderr, "eglMakeCurrent failed: 0x%x\n", eglGetError());
      return 1;
   }

   GLuint prog = glCreateProgram();
   glAttachShader(prog, compile(GL_VERTEX_SHADER, vs_src));
   glAttachShader(prog, compile(GL_FRAGMENT_SHADER, fs_src));
   glBindAttribLocation(prog, 0, "pos");
   glLinkProgram(prog);
   glUseProgram(prog);

   static const float tri[] = { -1, -1, 3, -1, -1, 3 };
   glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 0, tri);
   glEnableVertexAttribArray(0);
   glViewport(0, 0, 256, 256);
   glClearColor(0, 0, 1, 1);
   glClear(GL_COLOR_BUFFER_BIT);
   glDrawArrays(GL_TRIANGLES, 0, 3);
   glFinish();
   printf("minimal draw done\n");
   sleep(4); /* give shaderdump time to run */
   eglDestroySurface(dpy, surf);
   eglTerminate(dpy);
   wl_display_disconnect(wl);
   return 0;
}
