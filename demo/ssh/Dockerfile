FROM alpine:3.22
RUN apk add --no-cache openssh-server openssh-client-default sshpass
COPY sshd.sh users.sh attack.sh /
CMD ["sh", "/sshd.sh"]
