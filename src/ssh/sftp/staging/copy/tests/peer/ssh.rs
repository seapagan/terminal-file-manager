use super::*;
use crate::ssh::Credentials;
use russh::{
    Channel, ChannelId,
    keys::{PrivateKey, ssh_key::private::Ed25519Keypair},
    server,
};
use tokio::net::TcpListener;

struct Ssh {
    state: Arc<Mutex<State>>,
    channel: Option<Channel<server::Msg>>,
}

impl server::Handler for Ssh {
    type Error = russh::Error;

    async fn auth_password(&mut self, _: &str, _: &str) -> Result<server::Auth, Self::Error> {
        Ok(server::Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        if self.state.lock().unwrap().subsystems > 0 {
            reply
                .reject(russh::ChannelOpenFailure::ResourceShortage)
                .await;
        } else {
            assert!(self.channel.replace(channel).is_none());
            reply.accept().await;
        }
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        assert_eq!(name, "sftp");
        self.state.lock().unwrap().subsystems += 1;
        let stream = self.channel.take().unwrap().into_stream();
        session.channel_success(channel)?;
        wire::run(stream, Wire(self.state.clone())).await;
        Ok(())
    }
}

pub(in super::super) async fn start(
    state: State,
) -> (Session, Arc<Mutex<State>>, tokio::task::JoinHandle<()>) {
    let state = Arc::new(Mutex::new(state));
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&[4; 32]));
    let public = key.public_key().clone();
    let config = Arc::new(server::Config {
        keys: vec![key],
        ..Default::default()
    });
    let handler = Ssh {
        state: state.clone(),
        channel: None,
    };
    let task = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        server::run_stream(config, socket, handler)
            .await
            .unwrap()
            .await
            .unwrap();
    });
    let session = Session::connect(
        "127.0.0.1",
        port,
        "fixture",
        public,
        Credentials::Password("fixture"),
    )
    .await
    .unwrap();
    (session, state, task)
}

pub(in super::super) async fn finish(session: Session, peer: tokio::task::JoinHandle<()>) {
    session.disconnect().await.unwrap();
    timeout(CONNECT_TIMEOUT, peer).await.unwrap().unwrap();
}
