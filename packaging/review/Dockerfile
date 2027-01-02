ARG BASE=debian:trixie-slim
FROM ${BASE}
RUN useradd -u 19771 -d /home/review -s /bin/sh review
COPY yond yond-login yon-session yon /usr/local/bin/
ENV HOME=/home/review USER=review XDG_STATE_HOME=/home/review
USER 19771:19771
WORKDIR /home/review
ENTRYPOINT ["/usr/local/bin/yond","--user","--listen","127.0.0.1:4444","--authorized-keys","/home/review/allowed.pub"]
