"""Public, credential-free errors from catalog and indexer integrations."""


class IntegrationError(Exception):
    def __init__(self, message, code='upstream_unavailable', status=502):
        super().__init__(message)
        self.code = code
        self.status = status
