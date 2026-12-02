(ns portable.reduce-wrong)

(defn only-one [x] (prn :callback x))

(reduce (do (prn :reducer) only-one)
        (do (prn :init) 10)
        (do (prn :collection) [1]))
