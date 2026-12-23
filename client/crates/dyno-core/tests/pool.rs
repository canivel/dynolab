//! A whole pool on one computer, over loopback and on the processor: pair, connect, measure, forget and lose it.
//! It downloads llama.cpp (about 30 MB) into `DYNO_HOME`, so it only runs when asked. `DYNO_TEST_MODEL` adds a model.
use dyno_core::hub::Downloads;
use dyno_core::llama::{Options, Phase, Server};
use dyno_core::machine::Gpu;
use dyno_core::pool::lead::{self, Lead, Nearby};
use dyno_core::pool::share::{self, Share};
use dyno_core::pool::{PAIR_PORT, network};
use std::path::PathBuf;
use std::time::Duration;

async fn until(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..600 {
        if ok() { return; }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{what} didn't happen");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads llama.cpp; needs DYNO_HOME set to a test folder"]
async fn two_ends_on_one_computer() {
    assert!(std::env::var_os("DYNO_HOME").is_some(), "set DYNO_HOME to a test folder");
    for p in share::paired().unwrap() { Share::default().forget(&p.id).unwrap(); }
    for w in lead::workers().unwrap() { lead::forget(&w.id).unwrap(); }
    let (here, there) = (network::at([127, 0, 0, 1].into()).unwrap(), network::at([127, 0, 0, 2].into()).unwrap());
    let (share, lead, server, downloads) = (Share::default(), Lead::default(), Server::default(), Downloads::default());

    share.start(here.clone(), "cpu", &downloads).await.unwrap();
    tokio::spawn({ let share = share.clone(); async move { loop {
        share.observe(&[Gpu { id: Some("GPU-1".into()), name: "Test".into(), use_percent: 40, memory_used: 1, memory_total: 2, watts: None, watts_limit: None, celsius: Some(50) }]);
        tokio::time::sleep(Duration::from_secs(1)).await;
    } } });
    assert!(share.start(here, "cpu", &downloads).await.is_err(), "shared twice");

    let near = Nearby { name: "Other".into(), gpu: "Its GPU".into(), address: [127, 0, 0, 1].into(), port: PAIR_PORT };
    assert!(lead.pair(&there, &near).await.is_err(), "paired without a window");
    share.open_window().await.unwrap();
    for agree in [false, true] {
        let pairing = tokio::spawn({ let (l, t, n) = (lead.clone(), there.clone(), near.clone()); async move { l.pair(&t, &n).await } });
        until("both codes", || lead.status().code.is_some() && share.status().pairing.is_some_and(|w| w.code.is_some())).await;
        let code = lead.status().code.unwrap();
        assert_eq!(share.status().pairing.unwrap().code.unwrap(), code);
        assert!(share.answer("another code", true).is_err());
        lead.answer(&code, true).unwrap();
        share.answer(&code, agree).unwrap();
        assert_eq!(pairing.await.unwrap().is_ok(), agree);
        assert_eq!((share.status().paired.len(), lead::workers().unwrap().len()), (agree.into(), agree.into()));
    }
    until("the window to close", || share.status().pairing.is_none()).await;
    let w = lead::workers().unwrap().remove(0);

    // Checking connects, finds the GPU service and lets go.
    lead.start(&server, &downloads, &w.id, "cpu", None, &Options::default()).await.unwrap();
    let s = lead.status();
    assert!(s.phase == Phase::Stopped && s.devices.len() == 1 && s.devices[0].name == "Its GPU", "{s:?}");
    until("the check to disconnect", || share.status().connected.is_empty()).await;

    if let Some(model) = std::env::var_os("DYNO_TEST_MODEL").map(PathBuf::from) {
        let size = model.metadata().unwrap().len();
        let run = || async { lead.start(&server, &downloads, &w.id, "cpu", Some((model.clone(), size)), &Options { context: 2048, port: 18971, threads: 4, ..Default::default() }).await };
        run().await.unwrap();
        until("the model to run", || { let s = lead.status(); assert!(s.phase != Phase::Failed, "{:?}", s.error); s.phase == Phase::Running && s.readings.is_some() }).await;
        let s = lead.status();
        assert!(s.buffers["RPC0"] > 1.0 && s.readings.unwrap()["gpus"][0]["utilization_percent"] == 40, "{:?}", s.buffers);
        assert_eq!(share.status().connected, [share.status().paired[0].id.clone()]);
        lead.stop(&server).await;
        assert!(server.status().phase == Phase::Stopped && lead.status().phase == Phase::Stopped);

        // Forgetting a computer ends what it is running.
        run().await.unwrap();
        until("the model to run again", || lead.status().phase == Phase::Running).await;
        share.forget(&share.status().paired[0].id).unwrap();
        until("the lost connection", || lead.status().phase == Phase::Failed).await;
        assert!(server.status().phase == Phase::Failed && lead.status().error.unwrap().contains("lost"));
    } else {
        share.forget(&share.status().paired[0].id).unwrap();
    }
    let e = lead.start(&server, &downloads, &w.id, "cpu", None, &Options::default()).await.unwrap_err().to_string();
    assert!(e.contains("no longer accepts"), "{e}");
    lead::forget(&w.id).unwrap();

    share.stop();
    until("the ports to be free", || [50_052, 50_055, 50_056].iter().all(|p| std::net::TcpStream::connect(("127.0.0.1", *p)).is_err())).await;
    assert!(share.status().phase == Phase::Stopped);
}
