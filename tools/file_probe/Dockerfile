FROM python:3.13-slim-bookworm@sha256:259123e71b6488a8f4e3fef8bbb35882348f8edbe7e824cdb70740c284a95183
COPY probe.py /probe.py
ARG EXPIRES_AT=0
ENV PROBE_EXPIRES_AT=${EXPIRES_AT}
USER 65534:65534
ENTRYPOINT ["python", "-I", "-B", "-u", "/probe.py"]
