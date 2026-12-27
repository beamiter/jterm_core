"""Small WebKitGTK test driver for the native phone harness's private server."""
import hashlib
import json
import socket
import ssl
import time
from urllib.parse import urlsplit

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("WebKit2", "4.1")
from gi.repository import Gio, Gtk, WebKit2  # noqa: E402


def spin(predicate, timeout=16):
    deadline = time.monotonic() + timeout
    while not predicate():
        while Gtk.events_pending():
            Gtk.main_iteration_do(False)
        if time.monotonic() >= deadline:
            raise TimeoutError("WebKitGTK did not reach the expected state")
        time.sleep(.035)


class Browser:
    """Trust exactly the throwaway certificate in this harness's invitation."""

    def __init__(self, path):
        invitation = json.loads(path.read_text())
        self.url = invitation["url"]
        url = urlsplit(self.url)
        assert url.scheme == "https" and url.hostname == "127.0.0.1"
        with socket.create_connection((url.hostname, url.port), timeout=8) as raw:
            with ssl._create_unverified_context().wrap_socket(raw) as tls:
                cert = tls.getpeercert(binary_form=True)
                assert hashlib.sha256(cert).hexdigest() == invitation["fingerprint"]
        pem = ssl.DER_cert_to_PEM_cert(cert)
        context = WebKit2.WebContext.new_ephemeral()
        context.allow_tls_certificate_for_host(Gio.TlsCertificate.new_from_pem(pem, -1), url.hostname)
        self.window = Gtk.Window()
        self.window.set_default_size(360, 680)
        self.page = WebKit2.WebView.new_with_context(context)
        self.window.add(self.page)
        self.window.show_all()
        self.done = False
        self.page.connect("load-changed", self.loaded)
        print("WebKitGTK", WebKit2.get_major_version(), WebKit2.get_minor_version(),
              WebKit2.get_micro_version(), "360x680", flush=True)

    def loaded(self, _view, event):
        if event == WebKit2.LoadEvent.FINISHED:
            self.done = True

    def open(self, pair=False):
        self.done = False
        self.page.load_uri(self.url if pair else self.url.split("#")[0])
        spin(lambda: self.done)
        assert self.js("window.isSecureContext") == "true"

    def js(self, code):
        result = []

        def did_evaluate(view, operation):
            try:
                result.append(view.evaluate_javascript_finish(operation).to_string())
            except Exception as error:
                result.append(error)

        self.page.evaluate_javascript(code, -1, None, None, None, did_evaluate)
        spin(lambda: result)
        if isinstance(result[0], Exception):
            raise result[0]
        return result[0]

    def wait(self, condition):
        try:
            spin(lambda: self.js("!!(" + condition + ")") == "true", 24)
        except TimeoutError:
            raise TimeoutError("WebKitGTK waiting for " + condition) from None

    def click(self, selector):
        self.js(f"document.querySelector({json.dumps(selector)}).click()")

    def close(self):
        self.window.destroy()
