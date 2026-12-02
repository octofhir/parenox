(ns portable.private-lib)

(prn :lib-loaded)

(defn- hidden [x] (+ x 1))
(defn live [x] (+ x 10))

(defn from-inside []
  (let [via-simple hidden
        via-qualified portable.private-lib/hidden]
    [(hidden 1) (portable.private-lib/hidden 2)
     (via-simple 3) (via-qualified 4)]))
