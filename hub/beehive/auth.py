"""One admin password, set in the browser on first start.

Until a password exists, the hub prints a one-time setup code to its log
(`docker logs beehive`). Whoever can read the log can set the password; the
code stops working once a password is set. The password is stored as an
argon2id hash in /data/hub/admin.hash. Sessions live in memory: a restart
signs everyone out.
"""

import collections
import hmac
import logging
import os
import secrets
import time

from argon2 import PasswordHasher
from argon2.exceptions import InvalidHashError, VerificationError

log = logging.getLogger("beehive.auth")

SESSION_TTL = 12 * 3600
MIN_PASSWORD = 10


class Auth:
    def __init__(self, hash_file):
        self.hash_file = hash_file
        self.hasher = PasswordHasher()
        self.sessions = {}                               # token -> expiry
        self.failures = collections.defaultdict(list)    # address -> [times]
        self.setup_code = None
        if not self.password_set:
            self.setup_code = "-".join(secrets.token_hex(2) for _ in range(3))
            log.warning("\n\n  BeeHive setup code: %s\n  Open the dashboard and enter it to choose a password.\n",
                        self.setup_code)

    @property
    def password_set(self):
        return self.hash_file.exists()

    def set_password(self, code, password):
        if self.password_set or self.setup_code is None:
            raise PermissionError("A password is already set.")
        if not hmac.compare_digest(str(code).strip().lower().encode(), self.setup_code.encode()):
            raise PermissionError("That setup code is not right. It is in the BeeHive log.")
        if len(password) < MIN_PASSWORD:
            raise ValueError(f"Use at least {MIN_PASSWORD} characters.")
        self.hash_file.parent.mkdir(parents=True, exist_ok=True)
        tmp = self.hash_file.with_suffix(".tmp")
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w") as f:
            f.write(self.hasher.hash(password))
        tmp.replace(self.hash_file)
        self.setup_code = None

    def check_password(self, password):
        try:
            return self.hasher.verify(self.hash_file.read_text().strip(), str(password))
        except (OSError, VerificationError, InvalidHashError):
            return False

    def new_session(self):
        token = secrets.token_urlsafe(32)
        self.sessions[token] = time.time() + SESSION_TTL
        return token

    def valid(self, token):
        expiry = self.sessions.get(token or "")
        if expiry and expiry > time.time():
            return True
        self.sessions.pop(token or "", None)
        return False

    def end(self, token):
        self.sessions.pop(token or "", None)

    def throttled(self, address):
        now = time.time()
        self.failures[address] = [t for t in self.failures[address] if now - t < 600]
        return len(self.failures[address]) >= 8

    def failed(self, address):
        self.failures[address].append(time.time())

    def succeeded(self, address):
        self.failures.pop(address, None)
